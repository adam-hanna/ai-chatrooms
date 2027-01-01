//! Template files (`docs/design-template-files.md`, section 12; issue #665).
//!
//! 1. Each leaf of the schema has an example value in `full.json`.
//! 2. The full example goes through the real create path and comes back the
//!    same.
//! 3. Each provider of the catalog, each permission preset, each effort and
//!    each context policy writes and reads back, in each encoding.
//! 4. The three full examples read to the same value.
//! 5. The reference page names each leaf.
//! 6. The errors.
//!
//! Also: the export (mode 0600, no partial file, the relative path) and the
//! import through stand-in panels. No test opens a real panel.

mod common;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ai_chatrooms::catalog;
use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::commands::{
    create_room_with, export_template_file_with, import_template_file_with, room_template_with,
    save_template_with,
};
use ai_chatrooms::drivers::DriverFactory;
use ai_chatrooms::drivers::fake::FakeProvider;
use ai_chatrooms::error::ErrorKind;
use ai_chatrooms::events::EventSink;
use ai_chatrooms::model::{ContextPolicy, Effort, NewRoom, PermissionPreset, ProviderId};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig};
use ai_chatrooms::template_file::{
    self, FileError, Format, MAX_FILE_BYTES, OpenPanel, ReadFile, SavePanel, TEMP_PREFIX, schema,
};
use async_trait::async_trait;
use common::Sink;
use serde_json::Value;

/// The folder of the example files.
fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../site/public/templates")
}

/// The reference page of the format.
fn reference_page() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../site/reference/template-file.md")
}

fn example_bytes(name: &str) -> Vec<u8> {
    std::fs::read(examples().join(name)).unwrap()
}

/// Reads an example with `folder` as the folder of the file.
fn read_example(name: &str, folder: &Path) -> ReadFile {
    let format = Format::of_path(Path::new(name)).unwrap();
    template_file::read(&example_bytes(name), format, folder)
        .unwrap_or_else(|error| panic!("{name}: {error}"))
}

/// A folder for the reads: the path rule needs an absolute folder.
fn some_folder() -> PathBuf {
    std::env::temp_dir().join("tplfile-folder")
}

/// Each value at `pattern` (with `[]` for each index of a list).
fn values_at<'a>(value: &'a Value, pattern: &str) -> Vec<&'a Value> {
    let mut current = vec![value];
    for part in pattern.split('.') {
        let (key, list) = match part.strip_suffix("[]") {
            Some(key) => (key, true),
            None => (part, false),
        };
        current = current
            .into_iter()
            .filter_map(|value| value.get(key))
            .flat_map(|value| {
                if list {
                    value
                        .as_array()
                        .map(|items| items.iter().collect())
                        .unwrap_or_default()
                } else {
                    vec![value]
                }
            })
            .collect();
    }
    current
}

// ---------------------------------------------------------------------------
// 1. Each leaf has an example value
// ---------------------------------------------------------------------------

#[test]
fn each_leaf_of_the_schema_has_a_value_in_the_full_example() {
    let example: Value = serde_json::from_slice(&example_bytes("full.json")).unwrap();
    let skeleton = schema::shape();
    let leaves = schema::leaves();
    assert!(
        leaves.len() > 20,
        "the schema has too few leaves: {leaves:?}"
    );
    let mut missing = Vec::new();
    for leaf in &leaves {
        let empty = values_at(&skeleton, leaf)
            .first()
            .copied()
            .cloned()
            .unwrap_or(Value::Null);
        let given = values_at(&example, leaf);
        if !given
            .iter()
            .any(|value| !value.is_null() && **value != empty)
        {
            missing.push(leaf.clone());
        }
    }
    assert!(
        missing.is_empty(),
        "these fields of NewRoom have no example value in site/public/templates/full.json \
         (give each one a value that is not empty and not the default, and add it to full.toml, \
         full.yaml and site/reference/template-file.md): {missing:?}"
    );
}

#[test]
fn no_key_of_the_schema_names_a_record_of_one_computer() {
    // Section 10: never in a file.
    for leaf in schema::leaves() {
        let lower = leaf.to_ascii_lowercase();
        for word in [
            "trust", "allow", "apikey", "session", "token", "adopt", "route",
        ] {
            assert!(!lower.contains(word), "the schema has the field {leaf}");
        }
    }
    for field in [
        "trust",
        "alwaysAllow",
        "useApiKey",
        "sessionId",
        "token",
        "adopted",
    ] {
        let text = format!("{{\"agents\": [{{\"name\": \"a\", \"{field}\": true}}]}}");
        let error = template_file::read(text.as_bytes(), Format::Json, &some_folder()).unwrap_err();
        assert!(
            matches!(&error, FileError::UnknownField { field: name, .. } if name.ends_with(field)),
            "{field}: {error}"
        );
    }
}

// ---------------------------------------------------------------------------
// 2. The round trip through the real create path
// ---------------------------------------------------------------------------

fn git_env(root: &Path) -> BTreeMap<OsString, OsString> {
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let global = root.join("gitconfig");
    std::fs::write(&global, "").unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    [
        ("PATH", path),
        ("HOME", home.into_os_string()),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_CONFIG_GLOBAL", global.into_os_string()),
        ("GIT_CEILING_DIRECTORIES", root.as_os_str().to_owned()),
        ("GIT_AUTHOR_NAME", "Test".into()),
        ("GIT_AUTHOR_EMAIL", "test@example.invalid".into()),
        ("GIT_COMMITTER_NAME", "Test".into()),
        ("GIT_COMMITTER_EMAIL", "test@example.invalid".into()),
    ]
    .into_iter()
    .map(|(name, value)| (OsString::from(name), value))
    .collect()
}

fn git(env: &BTreeMap<OsString, OsString>, dir: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .env_clear()
        .envs(env)
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The IDs of the providers of the built-in catalog.
fn catalog_providers() -> Vec<ProviderId> {
    let ids: Vec<ProviderId> = catalog::builtin().unwrap().ids().cloned().collect();
    assert!(!ids.is_empty());
    ids
}

/// A core with a fake provider for each provider of the catalog.
struct Rig {
    _dir: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
    core: Core,
}

impl Rig {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = ai_chatrooms::process::platform::canonicalize(dir.path()).unwrap();
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let env = git_env(&root);
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&env, &repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README.md"), "invoices\n").unwrap();
        git(&env, &repo, &["add", "README.md"]);
        git(&env, &repo, &["commit", "-q", "-m", "init"]);
        let ids = catalog_providers();
        let factories = ids
            .iter()
            .map(|id| FakeProvider::new(id.as_str()).0 as Arc<dyn DriverFactory>)
            .collect();
        let config = CoreConfig::new(
            "test",
            "9.8.7",
            &data,
            factories,
            Arc::new(Sink::default()) as Arc<dyn EventSink>,
            ProviderOptions::for_fake_providers(env, &ids),
        );
        let core = Core::start_with(config).await.unwrap();
        Self {
            _dir: dir,
            root,
            repo,
            core,
        }
    }

    async fn shut_down(self) {
        tokio::time::timeout(
            CORE_SHUTDOWN_LIMIT + Duration::from_secs(1),
            self.core.shutdown(),
        )
        .await
        .expect("the shutdown returns in its limit");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_full_example_comes_back_from_a_real_room() {
    let rig = Rig::new().await;
    // The file is at the top of the repository: `repoPath = "."`.
    let file = read_example("full.json", &rig.repo);
    assert_eq!(file.room.repo_path, rig.repo.to_string_lossy());
    let snapshot = create_room_with(&rig.core, file.room.clone())
        .await
        .unwrap();
    let back = room_template_with(&rig.core, snapshot.room.id.clone())
        .await
        .unwrap();
    if let Some(field) = first_difference(&back, &file.room) {
        panic!(
            "the field `{field}` of the full example did not survive create_room and \
             room_template: the create path or the template of a room drops it"
        );
    }
    // The export of that room, in each encoding, reads back the same.
    for format in Format::ALL {
        let text = template_file::write("Billing team", &back, *format, &rig.repo).unwrap();
        let again = template_file::read(text.as_bytes(), *format, &rig.repo).unwrap();
        if let Some(field) = first_difference(&again.room, &file.room) {
            panic!("{format:?}: the field `{field}` did not survive the export and the read");
        }
        assert_eq!(again.template_name.as_deref(), Some("Billing team"));
    }
    rig.shut_down().await;
}

/// The path of the first leaf where `a` and `b` differ, in their JSON.
fn first_difference(a: &NewRoom, b: &NewRoom) -> Option<String> {
    fn walk(a: &Value, b: &Value, path: &str) -> Option<String> {
        match (a, b) {
            (Value::Object(left), Value::Object(right)) => {
                let mut keys: Vec<&String> = left.keys().chain(right.keys()).collect();
                keys.sort();
                keys.dedup();
                keys.into_iter().find_map(|key| {
                    let child = if path.is_empty() {
                        key.clone()
                    } else {
                        format!("{path}.{key}")
                    };
                    walk(
                        left.get(key).unwrap_or(&Value::Null),
                        right.get(key).unwrap_or(&Value::Null),
                        &child,
                    )
                })
            }
            (Value::Array(left), Value::Array(right)) if left.len() == right.len() => left
                .iter()
                .zip(right)
                .enumerate()
                .find_map(|(index, (x, y))| walk(x, y, &format!("{path}[{index}]"))),
            _ => (a != b).then(|| path.to_owned()),
        }
    }
    walk(
        &serde_json::to_value(a).unwrap(),
        &serde_json::to_value(b).unwrap(),
        "",
    )
}

// ---------------------------------------------------------------------------
// 3. Each value of each list
// ---------------------------------------------------------------------------

/// Writes `room` in `format` and reads it back.
fn round_trip(room: &NewRoom, format: Format) -> NewRoom {
    let folder = some_folder();
    let text = template_file::write("t", room, format, &folder).unwrap();
    template_file::read(text.as_bytes(), format, &folder)
        .unwrap_or_else(|error| panic!("{format:?}: {error}\n{text}"))
        .room
}

#[test]
fn each_provider_preset_effort_and_policy_reads_back_in_each_encoding() {
    let base = read_example("full.json", &some_folder()).room;
    let mut cases = 0;
    for format in Format::ALL {
        for provider in catalog_providers() {
            for preset in PermissionPreset::ALL {
                for effort in Effort::ALL {
                    for policy in ContextPolicy::ALL {
                        let mut room = base.clone();
                        let agent = &mut room.agents[0];
                        agent.provider = provider.clone();
                        agent.permission_preset = *preset;
                        agent.effort = Some(*effort);
                        agent.context_policy = Some(*policy);
                        let moderator = room.moderator.as_mut().unwrap();
                        moderator.settings.provider = provider.clone();
                        moderator.settings.effort = Some(*effort);
                        moderator.settings.context_policy = Some(*policy);
                        assert_eq!(round_trip(&room, *format), room, "{format:?}");
                        cases += 1;
                    }
                }
            }
        }
    }
    assert_eq!(
        cases,
        Format::ALL.len()
            * catalog_providers().len()
            * PermissionPreset::ALL.len()
            * Effort::ALL.len()
            * ContextPolicy::ALL.len()
    );
}

#[test]
fn no_value_reads_back_in_each_encoding() {
    // Section 3.3: `null`, and `"none"` in TOML.
    let mut room = read_example("full.json", &some_folder()).room;
    room.base_branch = None;
    room.settings.depth_cap = None;
    room.settings.turns_per_agent_per_hour = None;
    room.settings.concurrent_turns = None;
    room.settings.turn_budget = None;
    room.settings.moderator_turns_per_hour = None;
    room.settings.waiting_per_agent = None;
    for agent in &mut room.agents {
        agent.model = None;
        agent.effort = None;
        agent.context_policy = None;
        agent.compact_threshold = None;
    }
    let moderator = room.moderator.as_mut().unwrap();
    moderator.settings.model = None;
    moderator.settings.effort = None;
    moderator.settings.context_policy = None;
    moderator.settings.compact_threshold = None;
    for format in Format::ALL {
        assert_eq!(round_trip(&room, *format), room, "{format:?}");
    }
    let toml = template_file::write("t", &room, Format::Toml, &some_folder()).unwrap();
    assert!(toml.contains("turnBudget = \"none\""), "{toml}");
    assert!(!toml.contains("baseBranch"), "{toml}");
}

#[test]
fn none_in_a_text_field_stays_text() {
    let file = template_file::read(
        b"[[agents]]\nname = \"a\"\nrole = \"none\"\nmodel = \"none\"\n[settings]\nturnBudget = \"none\"\n",
        Format::Toml,
        &some_folder(),
    )
    .unwrap();
    assert_eq!(file.room.agents[0].role, "none");
    assert_eq!(file.room.agents[0].model.as_deref(), Some("none"));
    assert_eq!(file.room.settings.turn_budget, None);
    assert_eq!(file.given["settings"]["turnBudget"], Value::Null);
}

/// Section 3.3, "A value none": `"none"` means no value in a field that
/// takes no text. No effort and no model of the catalog may be `none`, or
/// the export of that value reads back as no value or as another value.
/// The values of the enums of the schema have their own test
/// (`template_file::tests::no_enum_value_of_the_schema_is_none`).
#[test]
fn no_effort_and_no_model_of_the_catalog_is_none() {
    let none = schema::NONE_TEXT;
    let text_of = |effort: &Effort| serde_json::to_value(effort).unwrap();
    for effort in Effort::ALL {
        assert_ne!(
            text_of(effort),
            none,
            "the effort {effort:?} is written as \"none\": a template file reads it as no \
             effort (docs/design-template-files.md, section 3.3, \"A value none\")"
        );
    }
    let catalog = catalog::builtin().unwrap();
    for id in catalog.ids() {
        let entry = catalog.entry(id).unwrap();
        let models = entry
            .fallback_models
            .iter()
            .map(|model| (model.id.as_str(), model.effort_levels.as_slice()))
            .chain(
                entry
                    .moderator_default
                    .iter()
                    .map(|default| (default.model.as_str(), default.effort.as_slice())),
            );
        for (model, efforts) in models {
            assert!(
                !model.eq_ignore_ascii_case(none),
                "the catalog of {id} has the model \"{model}\": a template file reads \
                 \"none\" as no value in other fields; give the model another ID \
                 (docs/design-template-files.md, section 3.3, \"A value none\")"
            );
            for effort in efforts {
                assert_ne!(text_of(effort), none, "{id}: {model}");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 4. The three encodings agree
// ---------------------------------------------------------------------------

#[test]
fn the_three_full_examples_read_to_the_same_value() {
    let folder = some_folder();
    let json = read_example("full.json", &folder);
    for name in ["full.toml", "full.yaml"] {
        let other = read_example(name, &folder);
        assert_eq!(other, json, "{name} differs from full.json");
    }
}

#[test]
fn the_full_toml_and_yaml_examples_are_the_export_of_the_json_example() {
    // So the examples on the reference page are what Export template… writes.
    let folder = examples();
    let json = read_example("full.json", &folder);
    let name = json.template_name.clone().unwrap();
    for format in [Format::Toml, Format::Yaml] {
        let file = format!("full.{}", format.extension());
        let written = template_file::write(&name, &json.room, format, &folder).unwrap();
        let stored = String::from_utf8(example_bytes(&file)).unwrap();
        assert_eq!(
            stored.replace("\r\n", "\n"),
            written,
            "site/public/templates/{file} differs from the export of full.json"
        );
    }
}

#[test]
fn the_short_example_is_valid_and_gives_only_its_fields() {
    let file = read_example("short.toml", &some_folder());
    let keys: Vec<&String> = file.given.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["agents", "brief", "name"]);
    let agent = file.given["agents"][0].as_object().unwrap();
    assert_eq!(agent.keys().collect::<Vec<_>>(), ["name", "role"]);
    assert_eq!(file.template_name, None);
}

// ---------------------------------------------------------------------------
// 5. The reference page
// ---------------------------------------------------------------------------

#[test]
fn the_reference_page_names_each_field() {
    let page = std::fs::read_to_string(reference_page()).unwrap();
    let missing: Vec<String> = schema::leaves()
        .into_iter()
        .chain(["version".to_owned(), "templateName".to_owned()])
        .filter(|leaf| !page.contains(&format!("`{leaf}`")))
        .collect();
    assert!(
        missing.is_empty(),
        "site/reference/template-file.md does not name these fields: {missing:?}"
    );
}

// ---------------------------------------------------------------------------
// 6. The errors
// ---------------------------------------------------------------------------

/// A text that a file can hold and an error must not show.
const MARK: &str = "zq-secret-mark";

fn error_of(text: &str, format: Format) -> FileError {
    let error = template_file::read(text.as_bytes(), format, &some_folder()).unwrap_err();
    assert!(
        !error.to_string().contains(MARK),
        "the error shows a value of the file: {error}"
    );
    error
}

#[test]
fn an_unknown_field_is_named_with_its_line() {
    let text = format!("name = \"{MARK}\"\n\n[[agents]]\nname = \"a\"\ntrust = true\n");
    let error = error_of(&text, Format::Toml);
    assert_eq!(
        error.to_string(),
        "line 5, unknown field \"agents[0].trust\"; the reference page of the file format names \
         each field"
    );
    let error = error_of(&format!("name: {MARK}\ncolour: red\n"), Format::Yaml);
    assert!(
        error
            .to_string()
            .starts_with("line 2, unknown field \"colour\""),
        "{error}"
    );
    let error = error_of(&format!("{{\"name\": \"{MARK}\", \"x\": 1}}"), Format::Json);
    assert!(
        error.to_string().starts_with("unknown field \"x\""),
        "{error}"
    );
}

#[test]
fn a_wrong_type_names_the_field_and_the_line() {
    let error = error_of(
        &format!("brief = \"{MARK}\"\n[settings]\ndepthCap = \"{MARK}\"\n"),
        Format::Toml,
    );
    assert_eq!(
        error.to_string(),
        "line 3, field \"settings.depthCap\": expected a whole number from 0 to 4294967295"
    );
    let error = error_of(
        &format!("agents:\n  - name: a\n    effort: {MARK}\n"),
        Format::Yaml,
    );
    let shown = error.to_string();
    assert!(
        shown.starts_with("line 3, field \"agents[0].effort\": expected"),
        "{shown}"
    );
    let error = error_of("{\"fullAuto\": \"yes\"}", Format::Json);
    assert_eq!(
        error.to_string(),
        "field \"fullAuto\": expected true or false"
    );
    let error = error_of("{\"agents\": {\"name\": \"a\"}}", Format::Json);
    assert_eq!(error.to_string(), "field \"agents\": expected a list");
}

#[test]
fn a_bad_agent_name_and_a_long_text_fail_with_the_check_of_the_hub() {
    let error = error_of("[[agents]]\nname = \"Bad Name\"\n", Format::Toml);
    assert!(matches!(error, FileError::Check(_)), "{error:?}");
    assert!(error.to_string().contains("not valid"), "{error}");
    let about = "a".repeat(400);
    let error = error_of(
        &format!("[[agents]]\nname = \"a\"\nabout = \"{about}\"\n"),
        Format::Toml,
    );
    assert!(matches!(error, FileError::Check(_)), "{error:?}");
    let error = error_of(
        "[[agents]]\nname = \"a\"\n[[agents]]\nname = \"a\"\n",
        Format::Toml,
    );
    assert!(matches!(error, FileError::Check(_)), "{error:?}");
}

#[test]
fn a_second_moderator_is_refused() {
    let error = error_of(
        "[[agents]]\nname = \"a\"\nisModerator = true\n[moderator]\nname = \"m\"\n",
        Format::Toml,
    );
    assert!(
        matches!(&error, FileError::UnknownField { refused: true, field, .. } if field == "agents[0].isModerator"),
        "{error:?}"
    );
    assert!(error.to_string().starts_with("line 3, "), "{error}");
}

#[test]
fn a_file_over_the_limit_is_refused() {
    let mut text = String::from("brief = \"");
    text.push_str(&"a".repeat(MAX_FILE_BYTES));
    text.push_str("\"\n");
    assert_eq!(
        template_file::read(text.as_bytes(), Format::Toml, &some_folder()),
        Err(FileError::TooLarge)
    );
}

#[test]
fn a_list_of_agents_over_the_limit_is_refused_before_the_other_checks() {
    let agents = vec![serde_json::json!({ "effort": "none", "unknown": 1 }); 13];
    let text = serde_json::json!({ "agents": agents }).to_string();
    let error = error_of(&text, Format::Json);
    assert!(
        matches!(&error, FileError::Field { field, .. } if field == "agents"),
        "{error:?}"
    );
    assert!(error.to_string().contains("at most 12 agents"), "{error}");
}

/// The time limit of one read of a large file (section 8). A read of each
/// case takes much less on a debug build; the limit is wide for a slow
/// runner. The cost of the read must grow with the size of the file, not
/// with its square.
const LARGE_FILE_LIMIT: Duration = Duration::from_secs(10);

/// Text near the size limit: `head`, `item(0)`, `item(1)` and so on, and
/// `tail`. An empty item ends the text before the limit.
fn near_the_limit(head: &str, item: impl Fn(usize) -> String, tail: &str) -> String {
    let mut text = head.to_owned();
    let mut index = 0;
    loop {
        let next = item(index);
        if next.is_empty() || text.len() + next.len() + tail.len() > MAX_FILE_BYTES {
            break;
        }
        text.push_str(&next);
        index += 1;
    }
    text.push_str(tail);
    text
}

#[test]
fn a_large_file_is_read_in_a_short_time() {
    let long_key = "k".repeat(MAX_FILE_BYTES / 2);
    let cases: Vec<(&str, Format, String)> = vec![
        (
            "JSON agents with \"none\"",
            Format::Json,
            near_the_limit(
                "{\"agents\": [",
                |index| {
                    format!(
                        "{}{{\"effort\": \"none\", \"contextPolicy\": \"none\"}}",
                        if index == 0 { "" } else { "," }
                    )
                },
                "]}",
            ),
        ),
        (
            "JSON table with many keys",
            Format::Json,
            near_the_limit(
                "{\"settings\": {",
                |index| format!("{}\"k{index}\": 1", if index == 0 { "" } else { "," }),
                "}}",
            ),
        ),
        (
            "JSON table with a key two times at the end",
            Format::Json,
            near_the_limit(
                "{\"x\": {",
                |index| format!("\"k{index}\": 1,"),
                "\"k0\": 1}}",
            ),
        ),
        (
            "TOML table with many keys",
            Format::Toml,
            near_the_limit("[settings]\n", |index| format!("k{index} = 1\n"), ""),
        ),
        (
            "TOML keys under a long key",
            Format::Toml,
            near_the_limit(
                &format!("[\"{long_key}\"]\n"),
                |index| format!("k{index} = 1\n"),
                "",
            ),
        ),
        (
            "TOML inline table on one line",
            Format::Toml,
            near_the_limit(
                "x = {",
                |index| format!("{}k{index} = 1", if index == 0 { "" } else { ", " }),
                "}\n",
            ),
        ),
        (
            "TOML agents with \"none\"",
            Format::Toml,
            near_the_limit(
                "",
                |_| "[[agents]]\neffort = \"none\"\ncontextPolicy = \"none\"\n".to_owned(),
                "",
            ),
        ),
        (
            "YAML keys under a long key",
            Format::Yaml,
            near_the_limit(
                // An explicit key: a plain key has at most 1024 characters.
                &format!("? {long_key}\n:\n"),
                |index| {
                    if index < 9_000 {
                        format!("  k{index}: 1\n")
                    } else {
                        String::new()
                    }
                },
                "",
            ),
        ),
        (
            "YAML agents with \"none\"",
            Format::Yaml,
            near_the_limit(
                "agents:\n",
                |index| {
                    if index < 3_000 {
                        format!("  - effort: none\n    name: a{index}\n")
                    } else {
                        String::new()
                    }
                },
                "",
            ),
        ),
    ];
    for (name, format, text) in cases {
        assert!(text.len() <= MAX_FILE_BYTES, "{name}");
        let start = std::time::Instant::now();
        let result = template_file::read(text.as_bytes(), format, &some_folder());
        let took = start.elapsed();
        println!(
            "{name}: {} bytes, {took:?}, {}",
            text.len(),
            result
                .as_ref()
                .map_or_else(ToString::to_string, |_| "read".to_owned())
        );
        assert!(
            took < LARGE_FILE_LIMIT,
            "{name}: the read of {} bytes took {took:?}",
            text.len()
        );
    }
}

/// A large valid file (many agents, prompts near the prompt limit of the
/// room, each value of section 3.3) is read in a short time too.
#[test]
fn a_large_valid_file_is_read_in_a_short_time() {
    let mut room = read_example("full.json", &some_folder()).room;
    let agent = room.agents[0].clone();
    room.agents = (0..10)
        .map(|index| {
            let mut copy = agent.clone();
            copy.name = format!("agent-{index}");
            copy.effort = None;
            copy.context_policy = None;
            copy.prompt = "Read the code and write a test.\n".repeat(150);
            copy
        })
        .collect();
    for format in Format::ALL {
        let text = template_file::write("t", &room, *format, &some_folder()).unwrap();
        assert!(text.len() <= MAX_FILE_BYTES);
        let start = std::time::Instant::now();
        let result = template_file::read(text.as_bytes(), *format, &some_folder());
        let took = start.elapsed();
        println!("valid {format:?}: {} bytes, {took:?}", text.len());
        assert!(took < LARGE_FILE_LIMIT, "{format:?}: {took:?}");
        assert_eq!(result.unwrap().room, room, "{format:?}");
    }
}

#[tokio::test]
async fn a_file_over_the_limit_is_refused_from_the_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.json");
    std::fs::write(&path, vec![b' '; MAX_FILE_BYTES + 1]).unwrap();
    assert_eq!(
        template_file::read_path(&path).await,
        Err(FileError::TooLarge)
    );
}

#[test]
fn a_yaml_alias_bomb_is_refused() {
    let bomb = "a: &a [\"lol\",\"lol\",\"lol\",\"lol\",\"lol\",\"lol\",\"lol\",\"lol\",\"lol\"]\n\
                b: &b [*a,*a,*a,*a,*a,*a,*a,*a,*a]\n\
                c: &c [*b,*b,*b,*b,*b,*b,*b,*b,*b]\n\
                d: &d [*c,*c,*c,*c,*c,*c,*c,*c,*c]\n\
                e: &e [*d,*d,*d,*d,*d,*d,*d,*d,*d]\n\
                f: &f [*e,*e,*e,*e,*e,*e,*e,*e,*e]\n";
    let error = error_of(bomb, Format::Yaml);
    assert!(error.to_string().contains("anchor"), "{error}");
    let error = error_of("name: *x\n", Format::Yaml);
    assert!(
        matches!(error, FileError::Form { .. } | FileError::Syntax { .. }),
        "{error:?}"
    );
    // Many values with no alias stop at the event limit.
    let many: String = (0..30_000).map(|_| "- 1\n").collect();
    let error = error_of(&format!("agents:\n{many}"), Format::Yaml);
    assert!(error.to_string().contains("too many values"), "{error}");
}

#[tokio::test]
async fn an_unknown_extension_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("team.txt");
    std::fs::write(&path, "name = \"a\"\n").unwrap();
    assert_eq!(
        template_file::read_path(&path).await,
        Err(FileError::UnknownExtension)
    );
}

#[test]
fn an_unknown_version_is_refused() {
    let error = error_of("version = 2\nname = \"a\"\n", Format::Toml);
    assert_eq!(
        error.to_string(),
        "line 1, field \"version\": expected 1; this app reads version 1 of the format"
    );
    let error = error_of("{\"version\": \"1\"}", Format::Json);
    assert!(error.to_string().contains("\"version\""), "{error}");
    assert!(template_file::read(b"version = 1\n", Format::Toml, &some_folder()).is_ok());
}

#[test]
fn a_syntax_error_gives_the_line_and_no_text_of_the_file() {
    let error = error_of(
        &format!("name = \"{MARK}\"\nbrief = {MARK}\n"),
        Format::Toml,
    );
    assert!(
        matches!(error, FileError::Syntax { position: Some(position), .. } if position.line == 2),
        "{error:?}"
    );
    let error = error_of(&format!("{{\"name\": \"{MARK}\",\n}}"), Format::Json);
    assert!(
        error
            .to_string()
            .starts_with("line 2, column 1: the file is not valid JSON"),
        "{error}"
    );
    let error = error_of(&format!("name: [{MARK}\n"), Format::Yaml);
    assert!(matches!(error, FileError::Syntax { .. }), "{error:?}");
    assert_eq!(
        template_file::read(b"  \n", Format::Toml, &some_folder()),
        Err(FileError::Empty)
    );
    assert!(matches!(
        template_file::read(b"[1, 2]", Format::Json, &some_folder()),
        Err(FileError::Form { .. })
    ));
}

#[test]
fn the_repository_path_rule() {
    let base = std::env::temp_dir().join("work");
    let folder = base.join("repo").join("templates");
    let read = |text: &str| template_file::read(text.as_bytes(), Format::Toml, &folder);
    let repo = base.join("repo").to_string_lossy().into_owned();
    assert_eq!(read("repoPath = \"..\"\n").unwrap().room.repo_path, repo);
    assert_eq!(
        read("repoPath = \"..\"\n").unwrap().given["repoPath"],
        repo.as_str()
    );
    let absolute = base.join("abs").to_string_lossy().into_owned();
    let text = toml::to_string(&serde_json::json!({ "repoPath": absolute })).unwrap();
    assert_eq!(read(&text).unwrap().room.repo_path, absolute);
    let absent = read("name = \"a\"\n").unwrap();
    assert_eq!(absent.given.get("repoPath"), None);
    assert!(read("repoPath = \"~/x\"\n").is_err());
}

// ---------------------------------------------------------------------------
// The commands with stand-in panels
// ---------------------------------------------------------------------------

struct StandInOpen(Option<PathBuf>);

#[async_trait]
impl OpenPanel for StandInOpen {
    async fn choose(&self) -> Result<Option<PathBuf>, FileError> {
        Ok(self.0.clone())
    }
}

struct StandInSave {
    path: Option<PathBuf>,
    asked: Mutex<Vec<String>>,
}

#[async_trait]
impl SavePanel for StandInSave {
    async fn choose(&self, suggested: &str) -> Result<Option<PathBuf>, FileError> {
        self.asked.lock().unwrap().push(suggested.to_owned());
        Ok(self.path.clone())
    }
}

fn leftovers(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(TEMP_PREFIX))
        .collect()
}

#[tokio::test]
async fn the_import_command_reads_the_file_of_the_panel() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("team.yaml");
    std::fs::write(&path, example_bytes("full.yaml")).unwrap();
    let file = import_template_file_with(&StandInOpen(Some(path)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(file.file_name, "team.yaml");
    assert_eq!(file.template_name.as_deref(), Some("Billing team"));
    assert_eq!(
        file.room["repoPath"],
        dir.path().to_string_lossy().as_ref(),
        "the relative path is relative to the folder of the file"
    );
    assert!(file.room.get("version").is_none());
    assert_eq!(
        import_template_file_with(&StandInOpen(None)).await.unwrap(),
        None
    );
    let bad = dir.path().join("bad.toml");
    std::fs::write(&bad, "colour = 1\n").unwrap();
    let error = import_template_file_with(&StandInOpen(Some(bad)))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_export_command_writes_a_private_file_and_no_partial_file() {
    let rig = Rig::new().await;
    let spec = read_example("full.json", &rig.repo).room;
    let summary = save_template_with(&rig.core, "Billing team".to_owned(), spec.clone(), false)
        .await
        .unwrap();
    for format in Format::ALL {
        let path = rig.repo.join(format!("team.{}", format.extension()));
        let panel = StandInSave {
            path: Some(path.clone()),
            asked: Mutex::new(Vec::new()),
        };
        let receipt = export_template_file_with(&rig.core, &panel, summary.id.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            panel.asked.lock().unwrap().as_slice(),
            ["billing-team.toml"]
        );
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(receipt.bytes, bytes.len() as u64);
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(
            !text.contains(&*rig.root.to_string_lossy()),
            "the export in the repository has an absolute path:\n{text}"
        );
        let back = template_file::read(&bytes, *format, &rig.repo).unwrap();
        assert_eq!(back.room, spec, "{format:?}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{format:?}");
        }
    }
    // Outside the repository: no path, in each encoding (section 7).
    let outside = rig.root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    for format in Format::ALL {
        let path = outside.join(format!("team.{}", format.extension()));
        let panel = StandInSave {
            path: Some(path.clone()),
            asked: Mutex::new(Vec::new()),
        };
        export_template_file_with(&rig.core, &panel, summary.id.clone())
            .await
            .unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(!text.contains("repoPath"), "{format:?}:\n{text}");
        assert!(
            !text.contains(&*rig.root.to_string_lossy()),
            "{format:?}:\n{text}"
        );
        let back = template_file::read(&bytes, *format, &outside).unwrap();
        assert_eq!(back.given.get("repoPath"), None, "{format:?}");
        assert_eq!(
            back.room,
            NewRoom {
                repo_path: String::new(),
                ..spec.clone()
            },
            "{format:?}"
        );
    }
    // A cancel writes nothing.
    let panel = StandInSave {
        path: None,
        asked: Mutex::new(Vec::new()),
    };
    assert_eq!(
        export_template_file_with(&rig.core, &panel, summary.id.clone())
            .await
            .unwrap(),
        None
    );
    // An unknown extension writes nothing.
    let panel = StandInSave {
        path: Some(outside.join("team.txt")),
        asked: Mutex::new(Vec::new()),
    };
    let error = export_template_file_with(&rig.core, &panel, summary.id.clone())
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    assert!(!outside.join("team.txt").exists());
    // A failed write leaves no file and no temporary file.
    let target = outside.join("folder.toml");
    std::fs::create_dir_all(target.join("inside")).unwrap();
    let panel = StandInSave {
        path: Some(target.clone()),
        asked: Mutex::new(Vec::new()),
    };
    let error = export_template_file_with(&rig.core, &panel, summary.id.clone())
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Io);
    assert!(target.is_dir());
    assert_eq!(leftovers(&outside), Vec::<String>::new());
    assert_eq!(leftovers(&rig.repo), Vec::<String>::new());
    // An unknown template opens no panel.
    let panel = StandInSave {
        path: Some(outside.join("x.toml")),
        asked: Mutex::new(Vec::new()),
    };
    let error = export_template_file_with(
        &rig.core,
        &panel,
        ai_chatrooms::model::TemplateId::from("tpl-none"),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
    assert!(panel.asked.lock().unwrap().is_empty());
    rig.shut_down().await;
}
