//! The schema of a template file (`docs/design-template-files.md`, section
//! 3): the keys of the JSON of `NewRoom`, taken from a skeleton, and the
//! checks of a read file.
//!
//! The module knows no field by name, except `isModerator` (refused) and the
//! keys of the file root that are not a field of `NewRoom` (`version`,
//! `templateName`). Each table of the file gets its keys from the JSON of
//! [`shape`]. The skeleton is a struct literal with no `..`: a new field of
//! `NewRoom`, `NewAgent`, `NewModerator` or `ModeratorSettings` does not
//! compile until the skeleton has it, and it is then a key of the file.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value};

use super::{FileError, Lines, child_path};
use crate::hub::validate::validate_template;
use crate::model::{
    ModeratorSettings, NewAgent, NewModerator, NewRoom, PermissionPreset, ProviderId, RoomSettings,
};

/// The paths of the fields that a file may not have, with `[]` for each
/// index. `isModerator` stays in `NewAgent` only for the templates of an
/// earlier version: a file names its moderator in `moderator` (section 3.2).
pub const REFUSED_FIELDS: &[&str] = &["agents[].isModerator"];

/// The text that means "no value" in a field that takes no text (section
/// 3.3).
pub const NONE_TEXT: &str = "none";

/// An agent with an empty value in each field: the value of an absent field
/// for the checks of the file layer (not the value of the wizard).
fn empty_agent() -> NewAgent {
    NewAgent {
        name: String::new(),
        role: String::new(),
        about: String::new(),
        provider: ProviderId(String::new()),
        model: None,
        effort: None,
        prompt: String::new(),
        is_moderator: false,
        worktree: false,
        permission_preset: PermissionPreset::EditWorktree,
        context_policy: None,
        compact_threshold: None,
    }
}

/// A moderator with an empty value in each field.
fn empty_moderator() -> NewModerator {
    NewModerator {
        name: String::new(),
        settings: ModeratorSettings {
            provider: ProviderId(String::new()),
            model: None,
            effort: None,
            about: String::new(),
            prompt: String::new(),
            context_policy: None,
            compact_threshold: None,
        },
    }
}

/// A room with an empty value in each field, and the default guardrails.
fn empty_room(agents: Vec<NewAgent>, moderator: Option<NewModerator>) -> NewRoom {
    NewRoom {
        name: String::new(),
        brief: String::new(),
        repo_path: String::new(),
        base_branch: None,
        settings: RoomSettings::default(),
        agents,
        moderator,
        full_auto: false,
    }
}

/// The JSON of the skeleton with one agent and a moderator: the keys of each
/// table of a file, and the value of each absent field.
pub fn shape() -> Value {
    serde_json::to_value(empty_room(vec![empty_agent()], Some(empty_moderator())))
        .unwrap_or(Value::Null)
}

/// The JSON of the skeleton with no agent and no moderator: the value of an
/// absent key of the file root.
fn fill() -> Value {
    serde_json::to_value(empty_room(Vec::new(), None)).unwrap_or(Value::Null)
}

/// Each leaf of the schema, with `[]` for each index of a list, for example
/// `agents[].permissionPreset` and `moderator.settings.prompt`. A refused
/// field is not a leaf.
pub fn leaves() -> Vec<String> {
    let mut found = Vec::new();
    collect_leaves(&shape(), "", &mut found);
    found.retain(|leaf| !REFUSED_FIELDS.contains(&leaf.as_str()));
    found
}

fn collect_leaves(value: &Value, path: &str, found: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                collect_leaves(child, &child_path(path, key), found);
            }
        }
        Value::Array(items) => match items.first() {
            Some(item) => collect_leaves(item, &format!("{path}[]"), found),
            None => found.push(path.to_owned()),
        },
        _ => found.push(path.to_owned()),
    }
}

/// `path` with `[]` for each index: `agents[2].name` gives `agents[].name`.
pub fn pattern(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut in_index = false;
    for c in path.chars() {
        match c {
            '[' => {
                in_index = true;
                out.push('[');
            }
            ']' => {
                in_index = false;
                out.push(']');
            }
            _ if in_index => {}
            other => out.push(other),
        }
    }
    out
}

/// Checks that each key of `given` is a key of the schema.
///
/// # Errors
///
/// [`FileError::UnknownField`] for the first key that the schema does not
/// have, or that is refused.
pub fn check_keys(given: &Value, lines: &Lines) -> Result<(), FileError> {
    walk_keys(given, &shape(), "", lines)
}

fn walk_keys(given: &Value, shape: &Value, path: &str, lines: &Lines) -> Result<(), FileError> {
    match (given, shape) {
        (Value::Object(map), Value::Object(keys)) => {
            for (key, value) in map {
                let child = child_path(path, key);
                let Some(child_shape) = keys.get(key) else {
                    return Err(FileError::unknown(&child, lines, false));
                };
                if REFUSED_FIELDS.contains(&pattern(&child).as_str()) {
                    return Err(FileError::unknown(&child, lines, true));
                }
                walk_keys(value, child_shape, &child, lines)?;
            }
            Ok(())
        }
        (Value::Array(items), Value::Array(shapes)) => {
            if let Some(item_shape) = shapes.first() {
                for (index, item) in items.iter().enumerate() {
                    walk_keys(item, item_shape, &format!("{path}[{index}]"), lines)?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// `given` over the skeleton: each absent key gets the value of the
/// skeleton. An absent key of the file root gets the value of [`fill`] (no
/// agent, no moderator).
fn merged(given: &Value) -> Value {
    merge(&fill(), &shape(), given)
}

fn merge(fill: &Value, shape: &Value, given: &Value) -> Value {
    match (given, shape) {
        (Value::Object(map), Value::Object(keys)) => {
            let mut out = Map::new();
            if let Value::Object(defaults) = fill {
                for (key, value) in defaults {
                    if !map.contains_key(key) {
                        out.insert(key.clone(), value.clone());
                    }
                }
            }
            for (key, value) in map {
                let child = keys.get(key).unwrap_or(&Value::Null);
                out.insert(key.clone(), merge(child, child, value));
            }
            Value::Object(out)
        }
        (Value::Array(items), Value::Array(shapes)) => {
            let item_shape = shapes.first().unwrap_or(&Value::Null);
            Value::Array(
                items
                    .iter()
                    .map(|item| merge(item_shape, item_shape, item))
                    .collect(),
            )
        }
        _ => given.clone(),
    }
}

/// The value at `path` (the form of [`child_path`]).
pub fn value_at<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    for step in steps(path) {
        current = match step {
            Step::Key(key) => current.get(key)?,
            Step::Index(index) => current.get(index)?,
        };
    }
    Some(current)
}

/// The value at `path`, to change it.
pub fn value_at_mut<'a>(value: &'a mut Value, path: &str) -> Option<&'a mut Value> {
    let mut current = value;
    for step in steps(path) {
        current = match step {
            Step::Key(key) => current.get_mut(key)?,
            Step::Index(index) => current.get_mut(index)?,
        };
    }
    Some(current)
}

enum Step<'a> {
    Key(&'a str),
    Index(usize),
}

/// The steps of a path such as `agents[1].name`. A key with `.` or `[` in
/// it does not occur in the schema.
fn steps(path: &str) -> Vec<Step<'_>> {
    let mut out = Vec::new();
    for part in path.split('.').filter(|part| !part.is_empty()) {
        let (key, rest) = part
            .split_once('[')
            .map_or((part, ""), |(key, rest)| (key, rest));
        if !key.is_empty() {
            out.push(Step::Key(key));
        }
        for index in rest.split('[') {
            if let Ok(index) = index.trim_end_matches(']').parse::<usize>() {
                out.push(Step::Index(index));
            }
        }
    }
    out
}

/// The path of an error of `serde_path_to_error`, in the form of
/// [`child_path`].
fn error_path(path: &serde_path_to_error::Path) -> String {
    let mut out = String::new();
    for segment in path.iter() {
        match segment {
            serde_path_to_error::Segment::Seq { index } => out.push_str(&format!("[{index}]")),
            serde_path_to_error::Segment::Map { key } => out = child_path(&out, key),
            serde_path_to_error::Segment::Enum { variant } => out = child_path(&out, variant),
            serde_path_to_error::Segment::Unknown => {}
        }
    }
    out
}

/// The expected type of a serde error, with no value of the file: the part
/// after "expected", in words for a user.
fn expected(error: &serde_json::Error) -> String {
    let text = error.to_string();
    let Some((_, after)) = text.split_once("expected ") else {
        return "a value of another type".to_owned();
    };
    let after = after.trim();
    match after {
        "u8" => "a whole number from 0 to 255".to_owned(),
        "u16" => "a whole number from 0 to 65535".to_owned(),
        "u32" => "a whole number from 0 to 4294967295".to_owned(),
        "u64" => "a whole number that is not negative".to_owned(),
        "a boolean" => "true or false".to_owned(),
        "a string" => "a text".to_owned(),
        "a sequence" => "a list".to_owned(),
        _ if after.starts_with("struct ") || after.starts_with("a map") => "a table".to_owned(),
        _ if after.starts_with("tuple struct ") => "a text".to_owned(),
        _ => after.to_owned(),
    }
}

/// Deserializes `given` over the skeleton into a `NewRoom`. A field whose
/// value is the text `"none"` and that takes no text gets `null` in
/// `given` (section 3.3).
///
/// # Errors
///
/// [`FileError::Field`] for the first field with a wrong value.
pub fn to_room(given: &mut Value, lines: &Lines) -> Result<NewRoom, FileError> {
    // Each round changes one "none" to `null`, so the rounds end.
    let mut rounds = count_none(given) + 1;
    loop {
        match serde_path_to_error::deserialize::<_, NewRoom>(merged(given)) {
            Ok(room) => return Ok(room),
            Err(error) => {
                let path = error_path(error.path());
                rounds = rounds.saturating_sub(1);
                if rounds > 0
                    && let Some(slot) = value_at_mut(given, &path)
                    && slot.as_str() == Some(NONE_TEXT)
                {
                    *slot = Value::Null;
                    continue;
                }
                return Err(FileError::field(&path, lines, expected(error.inner())));
            }
        }
    }
}

fn count_none(value: &Value) -> usize {
    match value {
        Value::String(text) => usize::from(text == NONE_TEXT),
        Value::Array(items) => items.iter().map(count_none).sum(),
        Value::Object(map) => map.values().map(count_none).sum(),
        _ => 0,
    }
}

/// True when the field at `path` of `spec` takes the text `"none"`: the
/// export of TOML leaves out a `null` there, and writes `"none"` in each
/// other field (section 3.3).
pub fn takes_text(spec: &Value, path: &str) -> bool {
    let mut probe = spec.clone();
    let Some(slot) = value_at_mut(&mut probe, path) else {
        return false;
    };
    *slot = Value::String(NONE_TEXT.to_owned());
    serde_json::from_value::<NewRoom>(probe).is_ok()
}

/// The repository path of the file (section 7): an absent or empty path
/// stays; a relative path is joined to `folder`, with `.` and `..` removed
/// by their text. A path with `~` at the start is refused.
///
/// # Errors
///
/// [`FileError::Field`] for a path with `~`.
pub fn resolve_repo_path(
    given: &mut Value,
    room: &mut NewRoom,
    folder: &Path,
    lines: &Lines,
) -> Result<(), FileError> {
    const FIELD: &str = "repoPath";
    let Some(Value::String(text)) = given.get(FIELD) else {
        return Ok(());
    };
    if text.is_empty() || Path::new(text).is_absolute() {
        return Ok(());
    }
    if text.starts_with('~') {
        return Err(FileError::field(
            FIELD,
            lines,
            "an absolute path or a path relative to the folder of the file; the app does not \
             expand ~"
                .to_owned(),
        ));
    }
    let resolved = lexical_join(folder, text).to_string_lossy().into_owned();
    room.repo_path.clone_from(&resolved);
    if let Some(slot) = given.get_mut(FIELD) {
        *slot = Value::String(resolved);
    }
    Ok(())
}

/// `folder` joined with `relative`, with `.` and `..` removed by their text.
pub fn lexical_join(folder: &Path, relative: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for component in folder.join(relative).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// The repository path as the export writes it (section 7): relative to
/// `folder` when `folder` is the repository or a folder in it, else as it
/// is.
pub fn exported_repo_path(repo_path: &str, folder: &Path) -> String {
    let repo = Path::new(repo_path);
    if repo_path.is_empty() || !repo.is_absolute() {
        return repo_path.to_owned();
    }
    let folder = lexical_join(folder, ".");
    match folder.strip_prefix(repo) {
        Ok(rest) => {
            let depth = rest
                .components()
                .filter(|part| matches!(part, Component::Normal(_)))
                .count();
            if depth == 0 {
                ".".to_owned()
            } else {
                vec![".."; depth].join("/")
            }
        }
        Err(_) => repo_path.to_owned(),
    }
}

/// The check of `save_template` (`hub/validate.rs`) on the room of a file,
/// with a neutral value in each required field that the file does not give
/// (section 3.2): a free name, a provider ID, an absolute path, and an agent
/// and a moderator when the file has none. So the hub sees only the values
/// of the file. `create_room` checks the room again at Start.
///
/// # Errors
///
/// The [`crate::hub::HubError`] of the check.
pub fn check_room(given: &Value, room: &NewRoom) -> Result<(), crate::hub::HubError> {
    const NEUTRAL_PROVIDER: &str = "provider";
    // The room name of the check of `save_template` for a template with no
    // room name (`commands::TEMPLATE_PLACEHOLDER_ROOM_NAME`).
    const NEUTRAL_ROOM_NAME: &str = "template";
    let mut checked = room.clone();
    let given_text = |value: Option<&Value>, key: &str| {
        value
            .and_then(|value| value.get(key))
            .and_then(Value::as_str)
            .is_some_and(|text| !text.is_empty())
    };
    let mut taken: HashSet<String> = checked
        .agents
        .iter()
        .map(|agent| agent.name.clone())
        .chain(
            checked
                .moderator
                .iter()
                .map(|moderator| moderator.name.clone()),
        )
        .filter(|name| !name.is_empty())
        .collect();
    let mut free_name = |base: &str| {
        let mut count = 1_usize;
        loop {
            let name = if count == 1 {
                base.to_owned()
            } else {
                format!("{base}-{count}")
            };
            if taken.insert(name.clone()) {
                return name;
            }
            count += 1;
        }
    };
    let given_agents = given.get("agents").and_then(Value::as_array);
    for (index, agent) in checked.agents.iter_mut().enumerate() {
        let source = given_agents.and_then(|agents| agents.get(index));
        if !given_text(source, "name") {
            agent.name = free_name("agent");
        }
        if !given_text(source, "provider") {
            agent.provider = ProviderId::from(NEUTRAL_PROVIDER);
        }
    }
    if checked.agents.is_empty() {
        let mut agent = empty_agent();
        agent.name = free_name("agent");
        agent.provider = ProviderId::from(NEUTRAL_PROVIDER);
        checked.agents.push(agent);
    }
    let given_moderator = given.get("moderator").filter(|value| value.is_object());
    let given_settings = given_moderator.and_then(|value| value.get("settings"));
    let mut moderator = checked.moderator.take().unwrap_or_else(empty_moderator);
    if !given_text(given_moderator, "name") {
        moderator.name = free_name("moderator");
    }
    if !given_text(given_settings, "provider") {
        moderator.settings.provider = ProviderId::from(NEUTRAL_PROVIDER);
    }
    checked.moderator = Some(moderator);
    if checked.name.trim().is_empty() {
        NEUTRAL_ROOM_NAME.clone_into(&mut checked.name);
    }
    if checked.repo_path.is_empty() {
        checked.repo_path = std::env::temp_dir().to_string_lossy().into_owned();
    }
    validate_template(&checked)
}
