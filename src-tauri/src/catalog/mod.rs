//! The provider catalog: `src-tauri/providers.json` (`docs/design-m4.md`,
//! section 5; PRD 6.3, 11.6, 14).
//!
//! The catalog holds the facts about each provider that are data, not code:
//! the display name, the executable name, the login command, the tested CLI
//! versions, the fallback model list and the texts that the UI shows. The
//! built-in file is compiled into the binary.
//!
//! The catalog holds no flag that a driver passes, no route variable and no
//! rule that weakens a safety check: those stay in the driver code (section
//! 5.1). This module knows no provider by name.
//!
//! Rules of the built-in file (section 5.2):
//!
//! - Each object refuses an unknown key.
//! - A provider ID has only lower-case letters, digits, `-` and `_`.
//! - An executable name is one path component with no `/`.
//! - Each fallback model has an `id`.
//! - A text has at most [`MAX_TEXT_CHARS`] characters and no control
//!   character but a line feed.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use crate::drivers::ModelInfo;
use crate::model::{Effort, PermissionPreset, ProviderId, ProviderTexts};

pub mod overlay;

/// The built-in catalog, compiled in.
const BUILTIN: &str = include_str!("../../providers.json");

/// The schema version that this app reads.
pub const SCHEMA: u32 = 1;

/// The most characters of one text of the catalog.
pub const MAX_TEXT_CHARS: usize = 1000;

/// The facts of each provider of the catalog.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalog {
    entries: BTreeMap<ProviderId, ProviderEntry>,
    /// What happened to the user file of section 5.3.
    pub overlay: OverlayState,
}

/// The facts of one provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderEntry {
    pub display_name: String,
    /// The name of the CLI. One path component.
    pub executable_name: String,
    /// The command that a user runs to log in. The UI shows it.
    pub login_command: String,
    /// The versions of the CLI whose recorded output the tests replay
    /// (`tests/fixtures/<provider>-<version>/`).
    pub tested_versions: Vec<String>,
    /// The models that the driver gives when the CLI gives no model list
    /// that the driver can read (section 5.2). Empty: no fallback.
    pub fallback_models: Vec<ModelInfo>,
    pub texts: ProviderTexts,
}

/// What happened to the user file (section 5.3).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum OverlayState {
    /// There is no user file.
    #[default]
    Absent,
    /// The user file is applied.
    Applied,
    /// The user file is not used. The text tells why, for the UI.
    Ignored(String),
}

/// Why a catalog file is not valid.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CatalogError {
    /// The text is not JSON of the schema.
    #[error("the built-in provider catalog cannot be read: {0}")]
    Parse(String),
    /// The JSON breaks a rule of section 5.2.
    #[error("the built-in provider catalog is not valid: {0}")]
    Invalid(String),
}

impl Catalog {
    /// A catalog with these entries and no user file. Tests use it.
    pub fn from_entries(entries: BTreeMap<ProviderId, ProviderEntry>) -> Self {
        Self {
            entries,
            overlay: OverlayState::Absent,
        }
    }

    /// The catalog with one more entry, or with the entry of `id` replaced.
    #[must_use]
    pub fn with_entry(mut self, id: ProviderId, entry: ProviderEntry) -> Self {
        self.entries.insert(id, entry);
        self
    }

    /// The entry of a provider.
    pub fn entry(&self, id: &ProviderId) -> Option<&ProviderEntry> {
        self.entries.get(id)
    }

    /// The ID of each provider, in order.
    pub fn ids(&self) -> impl Iterator<Item = &ProviderId> {
        self.entries.keys()
    }
}

/// The built-in file. A test proves that it parses. At runtime a failure is
/// `Error::Catalog`, and the core start fails with its text.
///
/// # Errors
///
/// Returns a [`CatalogError`] when the file breaks a rule.
pub fn builtin() -> Result<Catalog, CatalogError> {
    parse(BUILTIN)
}

/// The entry of one provider in the built-in file. Tests use it to make a
/// factory.
///
/// # Errors
///
/// Returns a [`CatalogError`] when the file breaks a rule or has no entry
/// for `id`.
pub fn builtin_entry(id: &str) -> Result<ProviderEntry, CatalogError> {
    builtin()?
        .entry(&ProviderId::from(id))
        .cloned()
        .ok_or_else(|| CatalogError::Invalid(format!("no entry for the provider {id}")))
}

/// The built-in file with the user file of section 5.3 applied. The core
/// calls it one time, at start.
///
/// # Errors
///
/// Returns a [`CatalogError`] when the built-in file breaks a rule. A bad
/// user file is no error: the catalog then has
/// [`OverlayState::Ignored`].
pub fn load(data_dir: &Path) -> Result<Catalog, CatalogError> {
    let mut catalog = builtin()?;
    catalog.overlay = overlay::apply(&mut catalog, data_dir);
    Ok(catalog)
}

/// Reads a catalog of schema 1 and checks the rules of section 5.2.
fn parse(text: &str) -> Result<Catalog, CatalogError> {
    let file: RawFile =
        serde_json::from_str(text).map_err(|error| CatalogError::Parse(error.to_string()))?;
    if file.schema != SCHEMA {
        return Err(CatalogError::Invalid(format!(
            "schema {} is not known; this app reads schema {SCHEMA}",
            file.schema
        )));
    }
    let mut entries = BTreeMap::new();
    for (id, raw) in file.providers {
        let entry = raw
            .check(&id)
            .map_err(|error| CatalogError::Invalid(format!("provider {id}: {error}")))?;
        entries.insert(ProviderId::from(id), entry);
    }
    Ok(Catalog::from_entries(entries))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    schema: u32,
    providers: BTreeMap<String, RawEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawEntry {
    display_name: String,
    executable_name: String,
    login_command: String,
    tested_versions: Vec<String>,
    #[serde(default)]
    fallback_models: Vec<RawModel>,
    texts: RawTexts,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawModel {
    id: String,
    /// Absent: the ID.
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    is_default: bool,
    #[serde(default)]
    effort_levels: Vec<Effort>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawTexts {
    preset_help: BTreeMap<PermissionPreset, String>,
    #[serde(default)]
    settings_note: Option<String>,
    #[serde(default)]
    adopt_note: Option<String>,
    #[serde(default)]
    approval_note: Option<String>,
}

impl RawEntry {
    fn check(self, id: &str) -> Result<ProviderEntry, String> {
        if id.is_empty()
            || !id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        {
            return Err("the ID must be lower-case letters, digits, '-' or '_'".to_owned());
        }
        check_text("displayName", &self.display_name)?;
        if self.display_name.trim().is_empty() {
            return Err("displayName is empty".to_owned());
        }
        check_executable_name(&self.executable_name)?;
        check_text("loginCommand", &self.login_command)?;
        for version in &self.tested_versions {
            check_text("testedVersions", version)?;
            if version.trim().is_empty() {
                return Err("testedVersions has an empty version".to_owned());
            }
        }
        let mut fallback_models = Vec::with_capacity(self.fallback_models.len());
        for model in self.fallback_models {
            if model.id.trim().is_empty() {
                return Err("a fallback model has no id".to_owned());
            }
            check_text("fallbackModels.id", &model.id)?;
            let display_name = model.display_name.unwrap_or_else(|| model.id.clone());
            check_text("fallbackModels.displayName", &display_name)?;
            fallback_models.push(ModelInfo {
                id: model.id,
                display_name,
                is_default: model.is_default,
                effort_levels: model.effort_levels,
            });
        }
        let texts = self.texts;
        for text in texts.preset_help.values() {
            check_text("presetHelp", text)?;
        }
        for (name, text) in [
            ("settingsNote", &texts.settings_note),
            ("adoptNote", &texts.adopt_note),
            ("approvalNote", &texts.approval_note),
        ] {
            if let Some(text) = text {
                check_text(name, text)?;
            }
        }
        Ok(ProviderEntry {
            display_name: self.display_name,
            executable_name: self.executable_name,
            login_command: self.login_command,
            tested_versions: self.tested_versions,
            fallback_models,
            texts: ProviderTexts {
                preset_help: texts.preset_help,
                settings_note: texts.settings_note,
                adopt_note: texts.adopt_note,
                approval_note: texts.approval_note,
            },
        })
    }
}

/// At most [`MAX_TEXT_CHARS`] characters, and no control character but a
/// line feed.
fn check_text(name: &str, text: &str) -> Result<(), String> {
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(format!("{name} has more than {MAX_TEXT_CHARS} characters"));
    }
    if text.chars().any(|c| c.is_control() && c != '\n') {
        return Err(format!("{name} has a control character"));
    }
    Ok(())
}

/// One path component: not empty, no `/`, not `.` or `..`, no control
/// character.
fn check_executable_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.chars().any(char::is_control)
    {
        return Err(format!("executableName {name:?} is not one path component"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn entry_json() -> Value {
        json!({
            "displayName": "P",
            "executableName": "p",
            "loginCommand": "p login",
            "testedVersions": ["1.0.0"],
            "fallbackModels": [],
            "texts": {
                "presetHelp": { "ask": "a", "edit_worktree": "e", "full_auto": "f" },
                "settingsNote": null,
                "adoptNote": null,
                "approvalNote": null
            }
        })
    }

    fn file_with(entry: Value) -> String {
        json!({ "schema": 1, "providers": { "p": entry } }).to_string()
    }

    #[test]
    fn the_builtin_file_parses_and_has_each_text() {
        let catalog = builtin().unwrap();
        assert_eq!(catalog.overlay, OverlayState::Absent);
        assert!(catalog.ids().count() >= 1);
        for id in catalog.ids() {
            let entry = catalog.entry(id).unwrap();
            assert!(!entry.display_name.is_empty(), "{id}");
            assert!(!entry.login_command.is_empty(), "{id}");
            assert!(!entry.tested_versions.is_empty(), "{id}");
            for preset in [
                PermissionPreset::Ask,
                PermissionPreset::EditWorktree,
                PermissionPreset::FullAuto,
            ] {
                assert!(
                    entry.texts.preset_help.contains_key(&preset),
                    "{id} {preset:?}"
                );
            }
        }
    }

    #[test]
    fn load_with_no_user_file_is_the_builtin_catalog() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()).unwrap(), builtin().unwrap());
    }

    #[test]
    fn a_good_file_gives_its_entry() {
        let mut entry = entry_json();
        entry["fallbackModels"] = json!([{ "id": "m1" }, {
            "id": "m2", "displayName": "M2", "isDefault": true, "effortLevels": ["low"]
        }]);
        let catalog = parse(&file_with(entry)).unwrap();
        let entry = catalog.entry(&ProviderId::from("p")).unwrap();
        assert_eq!(entry.executable_name, "p");
        assert_eq!(
            entry.fallback_models,
            [
                ModelInfo {
                    id: "m1".into(),
                    display_name: "m1".into(),
                    is_default: false,
                    effort_levels: Vec::new(),
                },
                ModelInfo {
                    id: "m2".into(),
                    display_name: "M2".into(),
                    is_default: true,
                    effort_levels: vec![Effort::Low],
                },
            ]
        );
        assert_eq!(entry.texts.preset_help[&PermissionPreset::Ask], "a");
    }

    #[test]
    fn each_rule_of_section_5_2_refuses_a_bad_file() {
        let bad = |change: &dyn Fn(&mut Value)| {
            let mut entry = entry_json();
            change(&mut entry);
            parse(&file_with(entry)).unwrap_err()
        };
        // An unknown key in each object.
        assert!(matches!(
            bad(&|e| e["flags"] = json!(["--bare"])),
            CatalogError::Parse(_)
        ));
        assert!(matches!(
            bad(&|e| e["texts"]["extra"] = json!("x")),
            CatalogError::Parse(_)
        ));
        assert!(matches!(
            bad(&|e| e["fallbackModels"] = json!([{ "id": "m", "flag": "--bare" }])),
            CatalogError::Parse(_)
        ));
        // A model with no id.
        assert!(matches!(
            bad(&|e| e["fallbackModels"] = json!([{ "displayName": "M" }])),
            CatalogError::Parse(_)
        ));
        assert!(matches!(
            bad(&|e| e["fallbackModels"] = json!([{ "id": " " }])),
            CatalogError::Invalid(_)
        ));
        // An executable name that is not one path component.
        for name in ["", ".", "..", "bin/p", "/usr/bin/p"] {
            assert!(
                matches!(
                    bad(&|e| e["executableName"] = json!(name)),
                    CatalogError::Invalid(_)
                ),
                "{name}"
            );
        }
        // A long text and a control character.
        let long = "x".repeat(MAX_TEXT_CHARS + 1);
        assert!(matches!(
            bad(&|e| e["texts"]["settingsNote"] = json!(long)),
            CatalogError::Invalid(_)
        ));
        assert!(matches!(
            bad(&|e| e["texts"]["presetHelp"]["ask"] = json!("a\tb")),
            CatalogError::Invalid(_)
        ));
        // A line feed is allowed.
        let mut entry = entry_json();
        entry["texts"]["presetHelp"]["ask"] = json!("a\nb");
        parse(&file_with(entry)).unwrap();
        // Another schema, an unknown top key, bad JSON.
        let mut other = serde_json::from_str::<Value>(&file_with(entry_json())).unwrap();
        other["schema"] = json!(2);
        assert!(matches!(
            parse(&other.to_string()).unwrap_err(),
            CatalogError::Invalid(_)
        ));
        other["schema"] = json!(1);
        other["more"] = json!({});
        assert!(matches!(
            parse(&other.to_string()).unwrap_err(),
            CatalogError::Parse(_)
        ));
        assert!(matches!(parse("{"), Err(CatalogError::Parse(_))));
    }
}
