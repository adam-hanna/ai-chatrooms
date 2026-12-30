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
//! - Each item of `testedVersions` has the form `N.N.N`
//!   ([`version_number`]).
//! - A provider has at most [`MAX_FALLBACK_MODELS`] fallback models. Each
//!   one has an `id` that is a plain model name ([`check_model_id`]), and
//!   no two have one `id`. A `displayName` is not empty; an absent one is
//!   the `id`.
//! - The `displayName` of a provider is not empty.
//! - M5 (proposed, P12; `docs/design-m5.md`, section 14): the optional
//!   `moderatorDefault` has a `model` that is a plain model name
//!   ([`check_model_id`]) and an optional `effort` that is a known effort
//!   level. It is data: the form uses it only when the model list of the
//!   provider has the model.
//! - A text has at most [`MAX_TEXT_CHARS`] characters, no control character
//!   but a line feed, and no zero-width or direction character.
//!
//! The user file of section 5.3 (`overlay.rs`) uses the same model rules.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use crate::drivers::ModelInfo;
use crate::model::{Effort, ModeratorDefault, PermissionPreset, ProviderId, ProviderTexts};

pub mod overlay;

/// The built-in catalog, compiled in.
const BUILTIN: &str = include_str!("../../providers.json");

/// The schema version that this app reads.
pub const SCHEMA: u32 = 1;

/// The most characters of one text of the catalog.
pub const MAX_TEXT_CHARS: usize = 1000;

/// The most fallback models of one provider.
pub const MAX_FALLBACK_MODELS: usize = 64;

/// The most bytes of the `id` of a fallback model (the limit of the model
/// value of the drivers).
pub const MAX_MODEL_ID_BYTES: usize = 128;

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
    /// M5 (proposed, P12): the suggestion for the model and the effort of a
    /// new moderator (`docs/design-m5.md`, section 14). `None`: no
    /// suggestion.
    pub moderator_default: Option<ModeratorDefault>,
    /// The text `texts.remoteNote` (issue #598): the allowed commands of
    /// this CLI that run with no sandbox, as one case of the warning of
    /// remote access on Windows and Linux (`docs/design-phone.md`, section
    /// 19.3). The core puts it after "An agent is such a program when it
    /// runs a command with no sandbox: on Full auto, after 'Allow once' or
    /// an 'Always allow' rule,". `None`: this CLI adds no case. The UI does
    /// not get it: the core builds the whole warning.
    pub remote_note: Option<String>,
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
    /// The text `remoteNote` of each entry that has one, in the order of
    /// the IDs (issue #598).
    pub fn remote_notes(&self) -> Vec<String> {
        self.entries
            .values()
            .filter_map(|entry| entry.remote_note.clone())
            .collect()
    }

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
    /// M5 (proposed, P12): optional.
    #[serde(default)]
    moderator_default: Option<RawModeratorDefault>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawModeratorDefault {
    model: String,
    /// Absent: no suggestion of an effort. An unknown level does not parse.
    #[serde(default)]
    effort: Option<Effort>,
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
    #[serde(default)]
    remote_note: Option<String>,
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
            if version_number(version) != Some(version.as_str()) {
                return Err("each item of testedVersions must be a version N.N.N".to_owned());
            }
        }
        let fallback_models = check_models(self.fallback_models)?;
        let moderator_default = self
            .moderator_default
            .map(|raw| {
                check_model_id(&raw.model)
                    .map_err(|_| {
                        format!(
                            "moderatorDefault.model is not a plain model name (ASCII letters, \
                             digits, - _ . : [ ], at most {MAX_MODEL_ID_BYTES} bytes, no - at \
                             the start)"
                        )
                    })
                    .map(|()| ModeratorDefault {
                        model: raw.model,
                        effort: raw.effort,
                    })
            })
            .transpose()?;
        let texts = self.texts;
        for text in texts.preset_help.values() {
            check_text("presetHelp", text)?;
        }
        for (name, text) in [
            ("settingsNote", &texts.settings_note),
            ("adoptNote", &texts.adopt_note),
            ("approvalNote", &texts.approval_note),
            ("remoteNote", &texts.remote_note),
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
            moderator_default,
            remote_note: texts.remote_note,
        })
    }
}

/// Checks the fallback models of a catalog file (section 5.2): each model has
/// an `id`, no two models have one `id`, and each text keeps the rules of
/// [`check_text`]. An absent `displayName` is the `id`. The user file of
/// section 5.3 uses the same rules. An error names no value of the file.
fn check_models(raw: Vec<RawModel>) -> Result<Vec<ModelInfo>, String> {
    if raw.len() > MAX_FALLBACK_MODELS {
        return Err(format!(
            "it has more than {MAX_FALLBACK_MODELS} fallback models"
        ));
    }
    let mut models: Vec<ModelInfo> = Vec::with_capacity(raw.len());
    let mut ids = std::collections::HashSet::with_capacity(raw.len());
    for model in raw {
        if model.id.trim().is_empty() {
            return Err("a fallback model has no id".to_owned());
        }
        check_model_id(&model.id)?;
        if !ids.insert(model.id.clone()) {
            return Err("two fallback models have the same id".to_owned());
        }
        let display_name = model.display_name.unwrap_or_else(|| model.id.clone());
        check_text("fallbackModels.displayName", &display_name)?;
        if display_name.trim().is_empty() {
            return Err("a fallback model has an empty displayName".to_owned());
        }
        models.push(ModelInfo {
            id: model.id,
            display_name,
            is_default: model.is_default,
            effort_levels: model.effort_levels,
        });
    }
    Ok(models)
}

/// The version number of a version text: the first word of the form
/// `N.N.N` (each `N` one or more digits), with punctuation at its ends and
/// a leading `v` removed (`docs/design-m4.md`, section 6.2). `None`: the
/// text has no such word.
///
/// Examples: `2.1.341 (Some CLI)` gives `2.1.341`, `some-cli 0.177.4`
/// gives `0.177.4`, and `tool 1.2.3-beta.1` gives `None`.
pub fn version_number(text: &str) -> Option<&str> {
    text.split_whitespace().find_map(|word| {
        let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        let word = word.strip_prefix('v').unwrap_or(word);
        let mut parts = 0;
        for part in word.split('.') {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            parts += 1;
        }
        (parts == 3).then_some(word)
    })
}

impl ProviderEntry {
    /// `ProviderStatus.version_tested` for the version text of the CLI
    /// (`docs/design-m4.md`, section 6.2). `None`: the text is empty.
    /// `Some(true)`: its version number is one of `tested_versions`.
    /// `Some(false)`: else, also when the text has no version number. The
    /// UI shows a warning for `Some(false)`. It never blocks a start.
    pub fn version_tested(&self, version_text: &str) -> Option<bool> {
        if version_text.trim().is_empty() {
            return None;
        }
        Some(version_number(version_text).is_some_and(|number| {
            self.tested_versions
                .iter()
                .any(|tested| tested.as_str() == number)
        }))
    }
}

impl OverlayState {
    /// `ProviderStatus.catalog_note` (section 5.3): the text for the UI when
    /// the app ignored the user file. `None` when the file is absent or
    /// applied.
    pub fn note(&self) -> Option<String> {
        match self {
            Self::Absent | Self::Applied => None,
            Self::Ignored(reason) => Some(format!(
                "The app does not use the file {} in its data folder: {reason}. \
                 The app uses its built-in values. Correct or remove the file, \
                 then restart the app.",
                overlay::USER_FILE
            )),
        }
    }
}

/// The `id` of a fallback model is a plain model name: at most
/// [`MAX_MODEL_ID_BYTES`] bytes of ASCII letters, digits, `-`, `_`, `.`,
/// `:`, `[` and `]`, with no `-` at the start. These are the rules of the
/// model value of the drivers, so that a model of the list never fails the
/// start of an agent. Thus no `id` looks like a flag, and none has a space,
/// a control character or a zero-width character.
fn check_model_id(id: &str) -> Result<(), String> {
    let plain = !id.is_empty()
        && !id.starts_with('-')
        && id.len() <= MAX_MODEL_ID_BYTES
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '[' | ']'));
    if plain {
        Ok(())
    } else {
        Err(format!(
            "a fallback model id is not a plain model name (ASCII letters, digits, \
             - _ . : [ ], at most {MAX_MODEL_ID_BYTES} bytes, no - at the start)"
        ))
    }
}

/// At most [`MAX_TEXT_CHARS`] characters, no control character but a line
/// feed, and no zero-width or direction character ([`is_hidden_char`]).
fn check_text(name: &str, text: &str) -> Result<(), String> {
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(format!("{name} has more than {MAX_TEXT_CHARS} characters"));
    }
    if text.chars().any(|c| c.is_control() && c != '\n') {
        return Err(format!("{name} has a control character"));
    }
    if text.chars().any(is_hidden_char) {
        return Err(format!("{name} has a zero-width or direction character"));
    }
    Ok(())
}

/// A character that the UI does not show but that changes the text: the
/// zero-width characters, the direction marks and controls, the word
/// joiners, the soft hyphen and the byte order mark.
fn is_hidden_char(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
    )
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
        // Empty display names.
        assert!(matches!(
            bad(&|e| e["displayName"] = json!(" ")),
            CatalogError::Invalid(_)
        ));
        assert!(matches!(
            bad(&|e| e["fallbackModels"] = json!([{ "id": "m", "displayName": "" }])),
            CatalogError::Invalid(_)
        ));
        // A model id that is not a plain model name.
        for id in [
            "-bare",
            "--bare",
            "a b",
            "a\nb",
            "a\u{202E}b",
            "a\u{200B}b",
            "é",
        ] {
            assert!(
                matches!(
                    bad(&|e| e["fallbackModels"] = json!([{ "id": id }])),
                    CatalogError::Invalid(_)
                ),
                "{id:?}"
            );
        }
        let long_id = "m".repeat(MAX_MODEL_ID_BYTES + 1);
        assert!(matches!(
            bad(&|e| e["fallbackModels"] = json!([{ "id": long_id }])),
            CatalogError::Invalid(_)
        ));
        let mut entry = entry_json();
        entry["fallbackModels"] = json!([
            { "id": "sonnet[1m]" }, { "id": "a-b_c.d:e" }, { "id": "m".repeat(MAX_MODEL_ID_BYTES) }
        ]);
        parse(&file_with(entry)).unwrap();
        // A hidden character in a text.
        assert!(matches!(
            bad(&|e| e["texts"]["presetHelp"]["ask"] = json!("a\u{202E}b")),
            CatalogError::Invalid(_)
        ));
        assert!(matches!(
            bad(&|e| e["fallbackModels"] = json!([{ "id": "m", "displayName": "M\u{200B}" }])),
            CatalogError::Invalid(_)
        ));
        // Too many models; the limit itself is allowed.
        let models = |count: usize| {
            (0..count)
                .map(|index| json!({ "id": format!("m{index}") }))
                .collect::<Vec<_>>()
        };
        assert!(matches!(
            bad(&|e| e["fallbackModels"] = json!(models(MAX_FALLBACK_MODELS + 1))),
            CatalogError::Invalid(_)
        ));
        let mut entry = entry_json();
        entry["fallbackModels"] = json!(models(MAX_FALLBACK_MODELS));
        parse(&file_with(entry)).unwrap();
        // A tested version that is not N.N.N, two models with one id.
        assert!(matches!(
            bad(&|e| e["testedVersions"] = json!(["1.0"])),
            CatalogError::Invalid(_)
        ));
        assert!(matches!(
            bad(&|e| e["fallbackModels"] = json!([{ "id": "m" }, { "id": "m" }])),
            CatalogError::Invalid(_)
        ));
    }

    /// Each text of the built-in file, one at a time, over the limit: the
    /// file is refused. Each text of the file as it is keeps the limit.
    #[test]
    fn each_builtin_text_over_the_limit_is_refused() {
        let file: Value = serde_json::from_str(BUILTIN).unwrap();
        let long = json!("x".repeat(MAX_TEXT_CHARS + 1));
        let mut paths: Vec<Vec<String>> = Vec::new();
        for (id, entry) in file["providers"].as_object().unwrap() {
            let at = |parts: &[&str]| {
                let mut path = vec!["providers".to_owned(), id.clone()];
                path.extend(parts.iter().map(|part| (*part).to_owned()));
                path
            };
            paths.push(at(&["displayName"]));
            paths.push(at(&["loginCommand"]));
            for (name, text) in entry["texts"].as_object().unwrap() {
                if name == "presetHelp" {
                    for preset in text.as_object().unwrap().keys() {
                        paths.push(at(&["texts", "presetHelp", preset]));
                    }
                } else {
                    paths.push(at(&["texts", name]));
                }
            }
            for (index, model) in entry["fallbackModels"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
            {
                let index = index.to_string();
                paths.push(at(&["fallbackModels", &index, "id"]));
                if model.get("displayName").is_some() {
                    paths.push(at(&["fallbackModels", &index, "displayName"]));
                }
            }
        }
        assert!(paths.len() > 10, "{paths:?}");
        for path in paths {
            let mut changed = file.clone();
            let mut at = &mut changed;
            for part in &path {
                at = match at {
                    Value::Array(items) => &mut items[part.parse::<usize>().unwrap()],
                    other => &mut other[part.as_str()],
                };
            }
            *at = long.clone();
            assert!(
                matches!(parse(&changed.to_string()), Err(CatalogError::Invalid(_))),
                "{path:?}"
            );
        }
    }

    #[test]
    fn the_version_number_is_the_first_n_n_n_word() {
        for (text, number) in [
            ("2.1.341 (Some CLI)", Some("2.1.341")),
            ("some-cli 0.177.4", Some("0.177.4")),
            ("tool v10.0.12, build 7", Some("10.0.12")),
            ("(1.2.3)", Some("1.2.3")),
            ("tool 1.2 then 3.4.5", Some("3.4.5")),
            ("tool 1.2.3-beta.1", None),
            ("tool 1.2.3.4", None),
            ("tool 1..3", None),
            ("", None),
        ] {
            assert_eq!(version_number(text), number, "{text}");
        }
    }

    #[test]
    fn version_tested_for_a_tested_an_untested_and_a_missing_version() {
        let mut entry = builtin_entry_for_tests();
        entry.tested_versions = vec!["1.2.3".to_owned(), "1.3.0".to_owned()];
        assert_eq!(entry.version_tested("tool 1.2.3"), Some(true));
        assert_eq!(entry.version_tested("1.3.0 (Tool)"), Some(true));
        assert_eq!(entry.version_tested("tool 1.2.4"), Some(false));
        assert_eq!(entry.version_tested("tool 1.2.30"), Some(false));
        assert_eq!(entry.version_tested("no number here"), Some(false));
        assert_eq!(entry.version_tested(""), None);
        assert_eq!(entry.version_tested("  "), None);
        entry.tested_versions.clear();
        assert_eq!(entry.version_tested("tool 1.2.3"), Some(false));
    }

    #[test]
    fn only_an_ignored_user_file_has_a_note() {
        assert_eq!(OverlayState::Absent.note(), None);
        assert_eq!(OverlayState::Applied.note(), None);
        let note = OverlayState::Ignored("it has no schema".to_owned())
            .note()
            .unwrap();
        assert!(note.contains("it has no schema"), "{note}");
        assert!(note.contains(overlay::USER_FILE), "{note}");
        assert!(note.contains("restart the app"), "{note}");
        assert!(check_text("note", &note).is_ok());
    }

    #[test]
    fn a_file_with_a_moderator_default_parses() {
        // `docs/design-m5.md`, section 14.
        let mut entry = entry_json();
        entry["moderatorDefault"] = json!({ "model": "fast-1.0", "effort": "low" });
        let catalog = parse(&file_with(entry)).unwrap();
        assert_eq!(
            catalog
                .entry(&ProviderId::from("p"))
                .unwrap()
                .moderator_default,
            Some(ModeratorDefault {
                model: "fast-1.0".into(),
                effort: Some(Effort::Low),
            })
        );
        let mut entry = entry_json();
        entry["moderatorDefault"] = json!({ "model": "fast" });
        let catalog = parse(&file_with(entry)).unwrap();
        assert_eq!(
            catalog
                .entry(&ProviderId::from("p"))
                .unwrap()
                .moderator_default
                .as_ref()
                .map(|default| default.effort),
            Some(None)
        );
        // An entry with no key has no suggestion.
        assert_eq!(builtin_entry_for_tests().moderator_default, None);
    }

    #[test]
    fn a_bad_moderator_default_is_refused() {
        let bad = |value: Value| {
            let mut entry = entry_json();
            entry["moderatorDefault"] = value;
            parse(&file_with(entry)).unwrap_err()
        };
        for value in [
            json!({ "model": "-flag" }),
            json!({ "model": "" }),
            json!({ "model": "a b" }),
            json!({ "model": "m".repeat(MAX_MODEL_ID_BYTES + 1) }),
        ] {
            let error = bad(value.clone());
            assert!(
                matches!(&error, CatalogError::Invalid(text) if text.contains("moderatorDefault")),
                "{value}: {error:?}"
            );
        }
        // An unknown effort, an unknown key and a missing model do not parse.
        for value in [
            json!({ "model": "m", "effort": "extreme" }),
            json!({ "model": "m", "flag": "--x" }),
            json!({ "effort": "low" }),
        ] {
            assert!(
                matches!(bad(value.clone()), CatalogError::Parse(_)),
                "{value}"
            );
        }
    }

    fn builtin_entry_for_tests() -> ProviderEntry {
        let catalog = parse(&file_with(entry_json())).unwrap();
        catalog.entry(&ProviderId::from("p")).unwrap().clone()
    }
}
