//! The user file of the catalog: `<data dir>/providers.json`
//! (`docs/design-m4.md`, section 5.3, decision 4).
//!
//! The file may set only the fallback model list of a provider whose
//! built-in entry has one. Its form:
//!
//! ```json
//! { "schema": 1, "providers": { "<provider id>": { "fallbackModels": [ … ] } } }
//! ```
//!
//! Each model has the form and the rules of the built-in file (section 5.2,
//! `check_models` in `catalog/mod.rs`). The user list replaces the built-in
//! list. The app ignores the whole file when it has:
//!
//! - another key, an unknown provider, or a provider with no built-in
//!   fallback list;
//! - a schema other than [`SCHEMA`], or no schema;
//! - a model that breaks a rule, or more than
//!   [`super::MAX_FALLBACK_MODELS`] models for one provider;
//! - bad JSON, or one key two times in one object;
//! - more than [`MAX_USER_FILE_BYTES`];
//! - a path that is not a regular file (a folder, a FIFO, a device), a link
//!   to nothing, or a file that the app cannot read.
//!
//! A link to a regular file is followed. An ignored file never stops the
//! app: the built-in values apply, the log has a warning with the reason,
//! and each `ProviderStatus` has the note of [`OverlayState::note`]. A
//! reason names no value and no unknown key of the file.
//!
//! The core reads the file one time, at start (`state::start` calls
//! [`super::load`]). The app never writes the file and never makes it: this
//! module only reads it.
//!
//! The kind of the path is checked before the open, because the open of a
//! FIFO waits for a writer. A FIFO that replaces the file between the check
//! and the open can still make the open wait. That needs write access to
//! the data directory; the app accepts this, because a fix needs a
//! platform-specific open (no wait) that this portable module does not have.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::Path;

use serde::Deserialize;
use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

use super::{Catalog, MAX_FALLBACK_MODELS, OverlayState, RawModel, SCHEMA, check_models};
use crate::drivers::ModelInfo;
use crate::model::{Effort, ProviderId};

/// The name of the user file in the data directory.
pub const USER_FILE: &str = "providers.json";

/// The most bytes of the user file. A larger file is ignored.
pub const MAX_USER_FILE_BYTES: u64 = 256 * 1024;

/// Applies the user file in `data_dir` to `catalog` and tells what happened.
/// An ignored file changes nothing in `catalog`.
pub(super) fn apply(catalog: &mut Catalog, data_dir: &Path) -> OverlayState {
    let state = match read(&data_dir.join(USER_FILE)) {
        Ok(None) => OverlayState::Absent,
        Err(reason) => OverlayState::Ignored(reason),
        Ok(Some(bytes)) => match fallback_lists(catalog, &bytes) {
            Err(reason) => OverlayState::Ignored(reason),
            Ok(lists) => {
                let providers = lists.len();
                for (id, models) in lists {
                    if let Some(entry) = catalog.entries.get_mut(&id) {
                        entry.fallback_models = models;
                    }
                }
                tracing::info!(
                    providers,
                    "the user file of the provider catalog is applied"
                );
                OverlayState::Applied
            }
        },
    };
    if let OverlayState::Ignored(reason) = &state {
        tracing::warn!(
            %reason,
            "the user file of the provider catalog is ignored; the built-in values apply"
        );
    }
    state
}

/// The bytes of the user file. `Ok(None)`: there is no file.
fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    // Check the kind before the open: an open of a FIFO can wait.
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        // A link to nothing is a file that the user made: give a note.
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return match std::fs::symlink_metadata(path) {
                Ok(_) => Err("it is a link to a file that does not exist".to_owned()),
                Err(_) => Ok(None),
            };
        }
        Err(error) => return Err(format!("the file cannot be read ({})", error.kind())),
    };
    let not_regular = || "it is not a regular file".to_owned();
    if !metadata.is_file() {
        return Err(not_regular());
    }
    let too_large = || format!("it has more than {} KiB", MAX_USER_FILE_BYTES / 1024);
    if metadata.len() > MAX_USER_FILE_BYTES {
        return Err(too_large());
    }
    let file = File::open(path).map_err(|error| match error.kind() {
        // The file went away after the check.
        ErrorKind::NotFound => "the file went away while the app read it".to_owned(),
        kind => format!("the file cannot be read ({kind})"),
    })?;
    // The path can change between the check and the open: check the file
    // that is open, too.
    let opened = file
        .metadata()
        .map_err(|error| format!("the file cannot be read ({})", error.kind()))?;
    if !opened.is_file() {
        return Err(not_regular());
    }
    let mut bytes = Vec::new();
    file.take(MAX_USER_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("the file cannot be read ({})", error.kind()))?;
    if bytes.len() as u64 > MAX_USER_FILE_BYTES {
        return Err(too_large());
    }
    Ok(Some(bytes))
}

/// The fallback list of each provider in the file, after each rule of
/// section 5.3. An error is the reason for the UI and the log.
fn fallback_lists(
    catalog: &Catalog,
    bytes: &[u8],
) -> Result<BTreeMap<ProviderId, Vec<ModelInfo>>, String> {
    let file: Value = serde_json::from_slice(bytes).map_err(|error| {
        format!(
            "it is not valid JSON (line {}, column {})",
            error.line(),
            error.column()
        )
    })?;
    // `Value` keeps the last value of a key that occurs two times. The rule
    // "any fault ignores the whole file" refuses it.
    if serde_json::from_slice::<UniqueKeys>(bytes).is_err() {
        return Err("an object in it has one key two times".to_owned());
    }
    let Value::Object(file) = file else {
        return Err("it is not a JSON object".to_owned());
    };
    if file.keys().any(|key| key != "schema" && key != "providers") {
        return Err("it has a key other than schema and providers".to_owned());
    }
    match file.get("schema").map(Value::as_u64) {
        None => return Err("it has no schema".to_owned()),
        Some(Some(schema)) if schema == u64::from(SCHEMA) => {}
        Some(_) => {
            return Err(format!(
                "its schema is not {SCHEMA}; this app reads only schema {SCHEMA}"
            ));
        }
    }
    let Some(providers) = file.get("providers") else {
        return Err("it has no providers object".to_owned());
    };
    let Value::Object(providers) = providers else {
        return Err("providers is not a JSON object".to_owned());
    };
    let mut lists = BTreeMap::new();
    for (id, value) in providers {
        let id = ProviderId::from(id.as_str());
        let Some(entry) = catalog.entry(&id) else {
            return Err("it names a provider that the app does not know".to_owned());
        };
        let name = &entry.display_name;
        if entry.fallback_models.is_empty() {
            return Err(format!(
                "{name} has no built-in fallback model list, so the file cannot set one"
            ));
        }
        let only_models = matches!(
            value,
            Value::Object(fields) if fields.len() == 1 && fields.contains_key("fallbackModels")
        );
        if !only_models {
            return Err(format!(
                "the entry of {name} must have only the key fallbackModels"
            ));
        }
        let Some(Value::Array(rows)) = value.get("fallbackModels") else {
            return Err(format!("fallbackModels of {name} is not a JSON array"));
        };
        if rows.len() > MAX_FALLBACK_MODELS {
            return Err(format!(
                "{name}: it has more than {MAX_FALLBACK_MODELS} fallback models"
            ));
        }
        let mut raw = Vec::with_capacity(rows.len());
        for (index, row) in rows.iter().enumerate() {
            let model = RawModel::deserialize(row).map_err(|_| {
                let levels: Vec<&str> = Effort::ALL.iter().map(Effort::as_str).collect();
                format!(
                    "fallback model {} of {name} is not valid: it needs an id, and it can \
                     have only displayName, isDefault and effortLevels ({})",
                    index + 1,
                    levels.join(", ")
                )
            })?;
            raw.push(model);
        }
        let models = check_models(raw).map_err(|error| format!("{name}: {error}"))?;
        lists.insert(id, models);
    }
    Ok(lists)
}

/// Any JSON value. An object with one key two times is an error, at each
/// depth. It keeps nothing: the reason of the error names no key.
struct UniqueKeys;

impl<'de> Deserialize<'de> for UniqueKeys {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(UniqueKeysVisitor)
    }
}

struct UniqueKeysVisitor;

impl<'de> Visitor<'de> for UniqueKeysVisitor {
    type Value = UniqueKeys;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }

    fn visit_unit<E: de::Error>(self) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<UniqueKeys, A::Error> {
        while seq.next_element::<UniqueKeys>()?.is_some() {}
        Ok(UniqueKeys)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<UniqueKeys, A::Error> {
        let mut keys = HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !keys.insert(key) {
                return Err(de::Error::custom("one key two times"));
            }
            map.next_value::<UniqueKeys>()?;
        }
        Ok(UniqueKeys)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::catalog::ProviderEntry;
    use crate::model::{Effort, ProviderTexts};

    /// A catalog with one provider `with` that has a fallback list and one
    /// provider `without` that has none.
    fn catalog() -> Catalog {
        let entry = |models: Vec<ModelInfo>| ProviderEntry {
            display_name: "Name".to_owned(),
            executable_name: "p".to_owned(),
            login_command: "p login".to_owned(),
            tested_versions: Vec::new(),
            fallback_models: models,
            texts: ProviderTexts::default(),
            moderator_default: None,
            remote_note: None,
        };
        Catalog::from_entries(BTreeMap::from([
            (
                ProviderId::from("with"),
                entry(vec![model("built-in", true)]),
            ),
            (ProviderId::from("without"), entry(Vec::new())),
        ]))
    }

    fn model(id: &str, is_default: bool) -> ModelInfo {
        ModelInfo {
            id: id.to_owned(),
            display_name: id.to_owned(),
            is_default,
            effort_levels: Vec::new(),
        }
    }

    /// Applies `text` as the user file to [`catalog`].
    fn applied(text: &str) -> (Catalog, OverlayState) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(USER_FILE), text).unwrap();
        let mut catalog = catalog();
        let state = apply(&mut catalog, dir.path());
        (catalog, state)
    }

    fn ignored(text: &str) -> String {
        let (catalog_after, state) = applied(text);
        assert_eq!(catalog_after, catalog(), "an ignored file changes nothing");
        match state {
            OverlayState::Ignored(reason) => reason,
            other => panic!("{other:?} for {text}"),
        }
    }

    #[test]
    fn a_good_file_replaces_the_list() {
        let text = json!({ "schema": 1, "providers": { "with": { "fallbackModels": [
            { "id": "a" },
            { "id": "b", "displayName": "B", "isDefault": true, "effortLevels": ["low", "max"] }
        ] } } });
        let (catalog, state) = applied(&text.to_string());
        assert_eq!(state, OverlayState::Applied);
        let entry = catalog.entry(&ProviderId::from("with")).unwrap();
        assert_eq!(
            entry.fallback_models,
            [
                model("a", false),
                ModelInfo {
                    id: "b".into(),
                    display_name: "B".into(),
                    is_default: true,
                    effort_levels: vec![Effort::Low, Effort::Max],
                },
            ]
        );
        // The other entry and the other fields do not change.
        let before = self::catalog();
        let before = before.entry(&ProviderId::from("with")).unwrap();
        assert_eq!(entry.texts, before.texts);
        assert_eq!(entry.tested_versions, before.tested_versions);
        assert_eq!(
            catalog.entry(&ProviderId::from("without")),
            self::catalog().entry(&ProviderId::from("without"))
        );
        // A file with no provider applies and changes nothing.
        let (same, state) = applied(&json!({ "schema": 1, "providers": {} }).to_string());
        assert_eq!(state, OverlayState::Applied);
        assert_eq!(same, self::catalog());
    }

    #[test]
    fn no_file_is_absent() {
        let dir = tempfile::tempdir().unwrap();
        let mut catalog = catalog();
        assert_eq!(apply(&mut catalog, dir.path()), OverlayState::Absent);
        assert_eq!(catalog, self::catalog());
        assert!(
            !dir.path().join(USER_FILE).exists(),
            "the app makes no file"
        );
    }

    #[test]
    fn each_rule_ignores_the_whole_file() {
        let good = json!({ "with": { "fallbackModels": [{ "id": "a" }] } });
        let file = |providers: Value| json!({ "schema": 1, "providers": providers }).to_string();
        let cases: Vec<(String, &str)> = vec![
            ("{".to_owned(), "not valid JSON"),
            ("[]".to_owned(), "not a JSON object"),
            (
                json!({ "schema": 1, "providers": good, "more": 1 }).to_string(),
                "a key other than",
            ),
            (json!({ "providers": good }).to_string(), "no schema"),
            (
                json!({ "schema": 2, "providers": good }).to_string(),
                "schema is not 1",
            ),
            (
                json!({ "schema": 0, "providers": good }).to_string(),
                "schema is not 1",
            ),
            (
                json!({ "schema": "1", "providers": good }).to_string(),
                "schema is not 1",
            ),
            (json!({ "schema": 1 }).to_string(), "no providers"),
            (
                json!({ "schema": 1, "providers": [] }).to_string(),
                "providers is not",
            ),
            (
                file(json!({ "with": { "fallbackModels": [{ "id": "a" }] }, "other": {} })),
                "does not know",
            ),
            (
                file(json!({ "without": { "fallbackModels": [{ "id": "a" }] } })),
                "no built-in fallback model list",
            ),
            (
                file(json!({ "with": { "fallbackModels": [], "displayName": "X" } })),
                "only the key fallbackModels",
            ),
            (file(json!({ "with": {} })), "only the key fallbackModels"),
            (
                file(json!({ "with": { "fallbackModels": {} } })),
                "not a JSON array",
            ),
            (
                file(json!({ "with": { "fallbackModels": [{ "displayName": "A" }] } })),
                "fallback model 1",
            ),
            (
                file(json!({ "with": { "fallbackModels": [{ "id": "a", "flags": ["--x"] }] } })),
                "fallback model 1",
            ),
            (
                file(
                    json!({ "with": { "fallbackModels": [{ "id": "a" }, { "id": "b", "effortLevels": ["xhigh"] }] } }),
                ),
                "fallback model 2",
            ),
            (
                file(json!({ "with": { "fallbackModels": [{ "id": " " }] } })),
                "has no id",
            ),
            (
                file(json!({ "with": { "fallbackModels": [{ "id": "a" }, { "id": "a" }] } })),
                "same id",
            ),
            (
                file(json!({ "with": { "fallbackModels": [{ "id": "a\tb" }] } })),
                "not a plain model name",
            ),
            (
                file(json!({ "with": { "fallbackModels": [{ "id": "--bare" }] } })),
                "not a plain model name",
            ),
            (
                file(json!({ "with": { "fallbackModels": [{ "id": "a", "displayName": "A\u{202E}" }] } })),
                "zero-width or direction",
            ),
            (
                file(json!({ "with": { "fallbackModels": [{ "id": "a", "displayName": "" }] } })),
                "empty displayName",
            ),
            (
                file(json!({ "with": { "fallbackModels": (0..=MAX_FALLBACK_MODELS)
                    .map(|index| json!({ "id": format!("m{index}") }))
                    .collect::<Vec<_>>() } })),
                "more than 64 fallback models",
            ),
            (
                r#"{"schema": 2, "schema": 1, "providers": {}}"#.to_owned(),
                "one key two times",
            ),
            (
                r#"{"schema": 1, "providers": {"with": {"fallbackModels": [{"id": "a", "id": "b"}]}}}"#
                    .to_owned(),
                "one key two times",
            ),
            (
                r#"{"schema": 1, "providers": {"with": {"fallbackModels": []}, "with": {"fallbackModels": []}}}"#
                    .to_owned(),
                "one key two times",
            ),
            (
                file(
                    json!({ "with": { "fallbackModels": [{ "id": "a", "displayName": "x".repeat(1001) }] } }),
                ),
                "more than 1000",
            ),
        ];
        for (text, part) in cases {
            let reason = ignored(&text);
            assert!(reason.contains(part), "{reason:?} for {text}");
        }
    }

    #[test]
    fn a_reason_names_no_value_of_the_file() {
        let secret = "sk-not-a-real-key-123";
        for text in [
            json!({ "schema": 1, "providers": {}, secret: secret }).to_string(),
            json!({ "schema": secret, "providers": {} }).to_string(),
            json!({ "schema": 1, "providers": { secret: {} } }).to_string(),
            json!({ "schema": 1, "providers": { "with": { "fallbackModels": [{ "id": secret, secret: 1 }] } } }).to_string(),
            json!({ "schema": 1, "providers": { "with": { "fallbackModels": [{ "id": 7, "displayName": secret }] } } }).to_string(),
            format!("{{\"schema\": 1, \"providers\": \"{secret}"),
        ] {
            let reason = ignored(&text);
            assert!(!reason.contains(secret), "{reason}");
        }
    }

    #[test]
    fn a_large_file_and_a_folder_are_ignored() {
        let large = format!(
            "{{\"schema\": 1, \"providers\": {{}}, \"pad\": \"{}\"}}",
            "x".repeat(usize::try_from(MAX_USER_FILE_BYTES).unwrap())
        );
        assert!(ignored(&large).contains("KiB"));

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(USER_FILE)).unwrap();
        let mut catalog = catalog();
        let state = apply(&mut catalog, dir.path());
        assert_eq!(
            state,
            OverlayState::Ignored("it is not a regular file".to_owned())
        );
        assert_eq!(catalog, self::catalog());
    }
}
