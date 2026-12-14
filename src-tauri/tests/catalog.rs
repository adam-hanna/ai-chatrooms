//! The user file of the provider catalog (`docs/design-m4.md`, section 5.3,
//! decision 4) through the public `catalog::load`, as `state::start` calls
//! it: each rule, the factory input, and the app never writes the file.
//!
//! The tests name no provider: they find the provider whose built-in entry
//! has a fallback model list, and one whose entry has none.

use std::path::Path;
use std::time::SystemTime;

use ai_chatrooms::catalog::{self, Catalog, OverlayState, overlay::USER_FILE};
use ai_chatrooms::drivers::ModelInfo;
use ai_chatrooms::model::{Effort, ProviderId};
use ai_chatrooms::state::app_factories;
use serde_json::{Value, json};

/// The ID of a provider whose built-in entry has a fallback list, and of one
/// whose entry has none.
fn providers() -> (ProviderId, ProviderId) {
    let builtin = catalog::builtin().unwrap();
    let has_list = |id: &&ProviderId| !builtin.entry(id).unwrap().fallback_models.is_empty();
    let with = builtin.ids().find(has_list).expect("one entry has a list");
    let without = builtin
        .ids()
        .find(|id| !has_list(id))
        .expect("one entry has no list");
    (with.clone(), without.clone())
}

fn write(dir: &Path, text: &str) {
    std::fs::write(dir.join(USER_FILE), text).unwrap();
}

fn load_with(text: &str) -> Catalog {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), text);
    catalog::load(dir.path()).unwrap()
}

fn file(id: &ProviderId, entry: Value) -> String {
    json!({ "schema": 1, "providers": { id.as_str(): entry } }).to_string()
}

/// The user list of the tests: no model name of a vendor.
fn user_models() -> Value {
    json!([
        { "id": "user-model-a", "displayName": "User model A", "isDefault": true, "effortLevels": ["low"] },
        { "id": "user-model-b" }
    ])
}

/// The catalog ignored the file: each entry is the built-in one.
fn assert_ignored(catalog: &Catalog, part: &str) {
    let OverlayState::Ignored(reason) = &catalog.overlay else {
        panic!("not ignored: {:?}", catalog.overlay);
    };
    assert!(reason.contains(part), "{reason:?} lacks {part:?}");
    let mut builtin = catalog::builtin().unwrap();
    builtin.overlay = catalog.overlay.clone();
    assert_eq!(catalog, &builtin, "an ignored file changes no entry");
    let note = catalog.overlay.note().unwrap();
    assert!(note.contains(reason.as_str()), "{note}");
}

#[test]
fn the_builtin_file_has_a_fallback_list_only_where_the_cli_needs_one() {
    let (with, _) = providers();
    let builtin = catalog::builtin().unwrap();
    let models = &builtin.entry(&with).unwrap().fallback_models;
    assert_eq!(models.iter().filter(|model| model.is_default).count(), 1);
    for model in models {
        assert!(!model.effort_levels.is_empty(), "{}", model.id);
    }
}

#[test]
fn no_user_file_is_absent_and_the_app_makes_none() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = catalog::load(dir.path()).unwrap();
    assert_eq!(catalog.overlay, OverlayState::Absent);
    assert_eq!(catalog.overlay.note(), None);
    assert_eq!(catalog, catalog::builtin().unwrap());
    assert!(!dir.path().join(USER_FILE).exists());
}

#[test]
fn a_good_user_file_is_applied_to_the_entry_that_the_factory_gets() {
    let (with, without) = providers();
    let catalog = load_with(&file(&with, json!({ "fallbackModels": user_models() })));
    assert_eq!(catalog.overlay, OverlayState::Applied);
    assert_eq!(catalog.overlay.note(), None);
    let builtin = catalog::builtin().unwrap();

    let entry = catalog.entry(&with).unwrap();
    assert_eq!(
        entry.fallback_models,
        [
            ModelInfo {
                id: "user-model-a".into(),
                display_name: "User model A".into(),
                is_default: true,
                effort_levels: vec![Effort::Low],
            },
            ModelInfo {
                id: "user-model-b".into(),
                display_name: "user-model-b".into(),
                is_default: false,
                effort_levels: Vec::new(),
            },
        ]
    );
    // Only the fallback list changes.
    let mut expected = builtin.entry(&with).unwrap().clone();
    expected.fallback_models = entry.fallback_models.clone();
    assert_eq!(entry, &expected);
    assert_eq!(catalog.entry(&without), builtin.entry(&without));

    // `state::start` makes the factories from this catalog: each factory
    // gets its entry by value, with the user list (`docs/design-m4.md`,
    // section 5.4). `app_factories` takes each entry from its argument: with
    // no entry for the provider it fails. A factory does not show its list,
    // so the proof that the driver gives the user list (`list_models` with
    // `from_fallback: true`) is a test of issue 2.2.
    let factories = app_factories(&catalog).unwrap();
    assert!(
        factories
            .iter()
            .any(|factory| factory.descriptor().id == with)
    );
    let mut entries = std::collections::BTreeMap::new();
    for id in catalog.ids().filter(|id| **id != with) {
        entries.insert(id.clone(), catalog.entry(id).unwrap().clone());
    }
    assert!(app_factories(&Catalog::from_entries(entries)).is_err());
}

/// Runs `catalog::load` on a thread and fails when it does not return in
/// a few seconds: the open of a FIFO waits for a writer.
#[cfg(unix)]
fn load_in_time(dir: &Path) -> Catalog {
    let dir = dir.to_owned();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(catalog::load(&dir).unwrap());
    });
    receive
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("catalog::load waits on the user file")
}

/// Makes a FIFO with `mkfifo` (on macOS and Linux).
#[cfg(unix)]
fn make_fifo(path: &Path) {
    let status = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success());
}

#[cfg(unix)]
#[test]
fn a_fifo_and_a_link_to_a_fifo_are_ignored_with_no_wait() {
    let dir = tempfile::tempdir().unwrap();
    make_fifo(&dir.path().join(USER_FILE));
    let catalog = load_in_time(dir.path());
    assert_ignored(&catalog, "not a regular file");

    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("fifo");
    make_fifo(&fifo);
    std::os::unix::fs::symlink(&fifo, dir.path().join(USER_FILE)).unwrap();
    let catalog = load_in_time(dir.path());
    assert_ignored(&catalog, "not a regular file");
}

#[cfg(unix)]
#[test]
fn a_link_is_followed_and_a_link_to_nothing_gives_a_note() {
    let (with, _) = providers();
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target.json");
    std::fs::write(
        &target,
        file(&with, json!({ "fallbackModels": user_models() })),
    )
    .unwrap();
    std::os::unix::fs::symlink(&target, dir.path().join(USER_FILE)).unwrap();
    assert_eq!(load_in_time(dir.path()).overlay, OverlayState::Applied);

    let dir = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(dir.path().join("nothing.json"), dir.path().join(USER_FILE))
        .unwrap();
    let catalog = load_in_time(dir.path());
    assert_ignored(&catalog, "a link to a file that does not exist");
}

#[test]
fn each_rule_of_section_5_3_ignores_the_whole_file() {
    let (with, without) = providers();
    let models = json!({ "fallbackModels": user_models() });
    let cases: Vec<(String, &str)> = vec![
        // Bad JSON.
        ("{ \"schema\": 1,".to_owned(), "not valid JSON"),
        // A newer, an older and no schema.
        (
            json!({ "schema": 2, "providers": { with.as_str(): models } }).to_string(),
            "schema is not 1",
        ),
        (
            json!({ "schema": 0, "providers": { with.as_str(): models } }).to_string(),
            "schema is not 1",
        ),
        (
            json!({ "providers": { with.as_str(): models } }).to_string(),
            "no schema",
        ),
        // Another key at the top.
        (
            json!({ "schema": 1, "providers": { with.as_str(): models }, "flags": ["--bare"] })
                .to_string(),
            "a key other than",
        ),
        // An unknown provider ID.
        (
            json!({ "schema": 1, "providers": {
                with.as_str(): models, "aichatrooms-unknown": models
            } })
            .to_string(),
            "does not know",
        ),
        // A provider with no built-in fallback list (PRD 6.3).
        (
            file(&without, models.clone()),
            "no built-in fallback model list",
        ),
        // Another key of a provider.
        (
            file(
                &with,
                json!({ "fallbackModels": user_models(), "executableName": "sh" }),
            ),
            "only the key fallbackModels",
        ),
        (
            file(
                &with,
                json!({ "fallbackModels": user_models(), "testedVersions": ["9.9.9"] }),
            ),
            "only the key fallbackModels",
        ),
        // A model that breaks a rule of section 5.2.
        (
            file(
                &with,
                json!({ "fallbackModels": [{ "displayName": "No id" }] }),
            ),
            "fallback model 1",
        ),
        (
            file(
                &with,
                json!({ "fallbackModels": [{
                    "id": "m", "displayName": "x".repeat(catalog::MAX_TEXT_CHARS + 1)
                }] }),
            ),
            "more than",
        ),
        (
            file(&with, json!({ "fallbackModels": [{ "id": "--bare" }] })),
            "not a plain model name",
        ),
    ];
    for (text, part) in cases {
        assert_ignored(&load_with(&text), part);
    }
}

#[test]
fn a_bad_user_file_never_fails_the_load() {
    let dir = tempfile::tempdir().unwrap();
    for text in ["", "null", "\u{0}\u{1}", "{\"schema\": 1, \"providers\": "] {
        write(dir.path(), text);
        let catalog = catalog::load(dir.path()).unwrap();
        assert!(
            matches!(catalog.overlay, OverlayState::Ignored(_)),
            "{text:?}"
        );
    }
}

#[test]
fn the_app_never_writes_the_user_file() {
    let (with, without) = providers();
    let texts = [
        file(&with, json!({ "fallbackModels": user_models() })),
        file(&without, json!({ "fallbackModels": user_models() })),
        "{".to_owned(),
    ];
    for text in texts {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(USER_FILE);
        write(dir.path(), &text);
        // An old time, so that a write in the same second shows.
        let old = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let before = std::fs::metadata(&path).unwrap();

        let catalog = catalog::load(dir.path()).unwrap();
        assert_ne!(catalog.overlay, OverlayState::Absent);

        let after = std::fs::metadata(&path).unwrap();
        assert_eq!(after.len(), before.len());
        assert_eq!(after.modified().unwrap(), before.modified().unwrap());
        assert_eq!(after.modified().unwrap(), old);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [USER_FILE], "the load makes no other file");
    }
}

#[test]
fn version_tested_for_a_tested_an_untested_and_a_missing_version_text() {
    let builtin = catalog::builtin().unwrap();
    for id in builtin.ids() {
        let entry = builtin.entry(id).unwrap();
        let tested = entry.tested_versions.first().unwrap();
        assert_eq!(
            entry.version_tested(&format!("{tested} (some CLI)")),
            Some(true),
            "{id}"
        );
        assert_eq!(
            entry.version_tested(&format!("some-cli {tested}")),
            Some(true),
            "{id}"
        );
        assert_eq!(
            entry.version_tested("some-cli 999.0.0"),
            Some(false),
            "{id}"
        );
        assert_eq!(entry.version_tested(""), None, "{id}");
    }
}
