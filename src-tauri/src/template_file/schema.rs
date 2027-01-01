//! The schema of a template file (`docs/design-template-files.md`, section
//! 3): the keys of the JSON of `NewRoom`, taken from a skeleton, and the
//! checks of a read file.
//!
//! The module knows no field by name, except `isModerator` (refused) and the
//! keys of the file root that are not a field of `NewRoom` (`version`,
//! `templateName`). Each table of the file gets its keys from the JSON of
//! [`shape`]. The skeleton is a struct literal with no `..`: a new field of
//! `NewRoom`, `NewAgent`, `NewModerator` or `ModeratorSettings` does not
//! compile until the skeleton has it. A new field of `RoomSettings` compiles
//! (the skeleton takes `RoomSettings::default()`), and `tests/template_file.rs`
//! then fails until the examples have it. A unit test (`tests.rs`) compares
//! the keys of each table of the skeleton with the fields of its type, so a
//! field that the JSON of the skeleton does not show (`skip_serializing_if`,
//! an `Option` of a table with `None`, a map) also fails.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use serde_json::{Map, Value};

use super::{FileError, Lines, child_path};
use crate::hub::validate::{MAX_AGENTS, validate_template};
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

/// The key of the list of agents: the only list of the schema. The read
/// checks its length before the other steps (section 8).
pub const AGENTS_KEY: &str = "agents";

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
    // The last "expected": the value of the file comes before it in the text
    // of serde, and can hold the word too.
    let Some((_, after)) = text.rsplit_once("expected ") else {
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

/// Checks the length of each list of the file (section 8), before the
/// steps whose cost grows with the count of values.
///
/// # Errors
///
/// [`FileError::Field`] for a list of agents over the limit of the hub.
pub fn check_counts(given: &Value, lines: &Lines) -> Result<(), FileError> {
    match given.get(AGENTS_KEY).and_then(Value::as_array) {
        Some(agents) if agents.len() > MAX_AGENTS => Err(FileError::field(
            AGENTS_KEY,
            lines,
            format!("a list of at most {MAX_AGENTS} agents"),
        )),
        _ => Ok(()),
    }
}

/// What a field of the schema does with the text `"none"` and with `null`
/// (section 3.3): `text` when it takes the text, `null` when it takes
/// `null`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoneRule {
    pub text: bool,
    pub null: bool,
}

/// The [`NoneRule`] of each table, list and leaf of the schema, by its
/// pattern (`agents[].effort`). It is found one time, from the skeleton: the
/// rule of a field depends only on its type.
pub fn none_rules() -> &'static HashMap<String, NoneRule> {
    static RULES: OnceLock<HashMap<String, NoneRule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let skeleton = shape();
        let mut patterns = Vec::new();
        collect_patterns(&skeleton, "", &mut patterns);
        patterns
            .into_iter()
            .map(|pattern| {
                let path = pattern.replace("[]", "[0]");
                let takes = |value: Value| {
                    let mut probe = skeleton.clone();
                    match value_at_mut(&mut probe, &path) {
                        Some(slot) => {
                            *slot = value;
                            serde_json::from_value::<NewRoom>(probe).is_ok()
                        }
                        None => false,
                    }
                };
                let rule = NoneRule {
                    text: takes(Value::String(NONE_TEXT.to_owned())),
                    null: takes(Value::Null),
                };
                (pattern, rule)
            })
            .collect()
    })
}

/// The pattern of each table, list and leaf of `value` under `path`.
fn collect_patterns(value: &Value, path: &str, found: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                let child_pattern = child_path(path, key);
                found.push(child_pattern.clone());
                collect_patterns(child, &child_pattern, found);
            }
        }
        Value::Array(items) => {
            if let Some(item) = items.first() {
                let item_pattern = format!("{path}[]");
                found.push(item_pattern.clone());
                collect_patterns(item, &item_pattern, found);
            }
        }
        _ => {}
    }
}

/// One pass over `given` (section 3.3): `"none"` becomes `null` in a field
/// that takes no text and takes `null`, and a `null` in a field that takes
/// text and no `null` is removed (the field is absent, as YAML `brief:`).
/// It follows the tables and lists of the skeleton only. Returns `true` when
/// the caller removes `value`.
fn settle(value: &mut Value, shape: &Value, pattern: &str) -> bool {
    let rule = none_rules().get(pattern).copied().unwrap_or(NoneRule {
        text: true,
        null: true,
    });
    match value {
        Value::String(text) if text == NONE_TEXT => {
            if !rule.text && rule.null {
                *value = Value::Null;
            }
            false
        }
        Value::Null => rule.text && !rule.null,
        Value::Object(map) => {
            if let Value::Object(keys) = shape {
                map.retain(|key, child| {
                    keys.get(key).is_none_or(|child_shape| {
                        !settle(child, child_shape, &child_path(pattern, key))
                    })
                });
            }
            false
        }
        Value::Array(items) => {
            if let Some(item_shape) = shape.as_array().and_then(|shapes| shapes.first()) {
                let item_pattern = format!("{pattern}[]");
                for item in items {
                    settle(item, item_shape, &item_pattern);
                }
            }
            false
        }
        _ => false,
    }
}

/// Deserializes `given` over the skeleton into a `NewRoom`, after one pass
/// of [`settle`] (section 3.3). The cost grows with the size of the file.
///
/// # Errors
///
/// [`FileError::Field`] for the first field with a wrong value.
pub fn to_room(given: &mut Value, lines: &Lines) -> Result<NewRoom, FileError> {
    settle(given, &shape(), "");
    serde_path_to_error::deserialize::<_, NewRoom>(merged(given)).map_err(|error| {
        FileError::field(&error_path(error.path()), lines, expected(error.inner()))
    })
}

/// True when the field at `path` takes the text `"none"`: the export of TOML
/// leaves out a `null` there, and writes `"none"` in each other field
/// (section 3.3).
pub fn takes_text(path: &str) -> bool {
    none_rules()
        .get(&pattern(path))
        .is_some_and(|rule| rule.text)
}

/// The names of the devices of Windows (section 7.1). A part of a path
/// with one of these names, in any case and with or without an extension,
/// opens the device on Windows.
const DEVICE_NAMES: &[&str] = &[
    "CON",
    "PRN",
    "AUX",
    "NUL",
    "CONIN$",
    "CONOUT$",
    "COM0",
    "COM1",
    "COM2",
    "COM3",
    "COM4",
    "COM5",
    "COM6",
    "COM7",
    "COM8",
    "COM9",
    "COM\u{b9}",
    "COM\u{b2}",
    "COM\u{b3}",
    "LPT0",
    "LPT1",
    "LPT2",
    "LPT3",
    "LPT4",
    "LPT5",
    "LPT6",
    "LPT7",
    "LPT8",
    "LPT9",
    "LPT\u{b9}",
    "LPT\u{b2}",
    "LPT\u{b3}",
];

/// True when `text` names a network place (section 7.1), on each system, by
/// its text only. The rules:
///
/// - It starts with two separators (`/` or `\`, in any mix): a UNC path
///   (`\\server\share`, `//server/share`), and the forms `\\?\` and
///   `\\.\` (with `\\?\UNC\`). These are all the prefixes of
///   `std::path::Prefix` on Windows, except a drive letter.
/// - It starts with `\??\` (or `/??/`): a path of the object manager of
///   Windows.
/// - It starts with a drive letter and a colon with no separator after them
///   (`C:folder`): a path relative to the current folder of a drive.
pub fn is_network_path(text: &str) -> bool {
    let separator = |c: char| c == '/' || c == '\\';
    let mut chars = text.chars();
    let first = chars.next();
    let second = chars.next();
    let third = chars.next();
    if first.is_some_and(separator) && second.is_some_and(separator) {
        return true;
    }
    if first.is_some_and(separator)
        && second == Some('?')
        && third == Some('?')
        && chars.next().is_some_and(separator)
    {
        return true;
    }
    is_drive_relative(text)
}

/// True when `text` starts with a drive letter and a colon with no separator
/// after them (`C:folder`, `C:`): a path relative to the current folder of a
/// drive on Windows. By the text only, on each system.
pub fn is_drive_relative(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.next() == Some(':')
        && !chars.next().is_some_and(|c| c == '/' || c == '\\')
}

/// True when a part of `text` has the name of a device of Windows
/// ([`DEVICE_NAMES`]), with or without an extension, on each system, by its
/// text only (section 7.1).
pub fn has_device_name(text: &str) -> bool {
    text.split(['/', '\\']).any(|part| {
        let stem = part
            .split(['.', ':'])
            .next()
            .unwrap_or(part)
            .trim_end_matches(' ')
            .to_uppercase();
        DEVICE_NAMES.contains(&stem.as_str())
    })
}

/// True when `text` names a network place ([`is_network_path`]) or has a
/// device name ([`has_device_name`]).
pub fn is_network_or_device(text: &str) -> bool {
    is_network_path(text) || has_device_name(text)
}

/// The refusal of a device name in `repoPath` (section 7.1). It holds no
/// value of the file.
pub const DEVICE_NAME_REFUSAL: &str = "a path with no part that has the name of a Windows device \
     (CON, PRN, AUX, NUL, CONIN$, CONOUT$, COM0 to COM9, LPT0 to LPT9, also with the digit ¹, \
     ² or ³), in any case and with or without an extension, also in the folders above it; a \
     template file must work on each system, so the app refuses such a path on each system. \
     Rename the folder, or leave out repoPath and choose the folder in the wizard";

/// The refusal of a part with a drive after the first part of `repoPath`
/// (section 7.1). It holds no value of the file.
pub const DRIVE_PART_REFUSAL: &str = "a path with no drive (such as X:) after its first part; on \
     Windows such a part makes the rest of the path relative to that drive, so the path would \
     not be the one that the file writes";

/// The repository path of the file (section 7), by its text only: the core
/// opens no file and no folder for it. An absent or empty path stays. A
/// relative path is joined to `folder`, and `.` and `..` are removed from
/// each path by their text. A path with `~` at the start and a network path
/// ([`is_network_path`]) are refused. A path with a device name
/// ([`has_device_name`]) is refused, in the text of the file and in the
/// joined path. A joined path relative to a drive is refused: on Windows a
/// later part `X:` gives one. Returns `true` when the path is outside
/// `folder`: the note of the wizard names it.
///
/// # Errors
///
/// [`FileError::Field`] for a path with `~`, a network path, a path with a
/// device name or a joined path relative to a drive.
pub fn resolve_repo_path(
    given: &mut Value,
    room: &mut NewRoom,
    folder: &Path,
    lines: &Lines,
) -> Result<bool, FileError> {
    const FIELD: &str = "repoPath";
    let Some(Value::String(text)) = given.get(FIELD) else {
        return Ok(false);
    };
    if text.is_empty() {
        return Ok(false);
    }
    if is_network_path(text) {
        return Err(FileError::field(
            FIELD,
            lines,
            "a folder on a disk of this computer; a template file may not name a network path"
                .to_owned(),
        ));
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
    let joined = lexical_join(folder, text);
    let resolved = joined.to_string_lossy().into_owned();
    if has_device_name(text) || has_device_name(&resolved) {
        return Err(FileError::field(
            FIELD,
            lines,
            DEVICE_NAME_REFUSAL.to_owned(),
        ));
    }
    // On Windows a later part `X:` replaces the joined path with a path
    // relative to a drive. On another system the joined path starts with a
    // separator, so a `:` in a folder name is never refused here.
    if is_drive_relative(&resolved) {
        return Err(FileError::field(
            FIELD,
            lines,
            DRIVE_PART_REFUSAL.to_owned(),
        ));
    }
    let outside = !joined.starts_with(lexical_join(folder, "."));
    room.repo_path.clone_from(&resolved);
    if let Some(slot) = given.get_mut(FIELD) {
        *slot = Value::String(resolved);
    }
    Ok(outside)
}

/// `folder` joined with `relative`, with `.` and `..` removed by their text.
/// An absolute `relative` replaces `folder`.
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
/// `folder` when `folder` is the repository or a folder in it. `None` when
/// `folder` is outside the repository: the file then has no `repoPath`, so
/// that it holds no path of this computer, and the wizard asks for it. Also
/// `None` when the repository path has a device name ([`has_device_name`]):
/// the import refuses the joined path of such a file, so the file gets no
/// `repoPath` and imports again.
pub fn exported_repo_path(repo_path: &str, folder: &Path) -> Option<String> {
    let repo = Path::new(repo_path);
    if repo_path.is_empty() || !repo.is_absolute() {
        return Some(repo_path.to_owned());
    }
    if has_device_name(repo_path) {
        return None;
    }
    let folder = lexical_join(folder, ".");
    let rest = folder.strip_prefix(repo).ok()?;
    let depth = rest
        .components()
        .filter(|part| matches!(part, Component::Normal(_)))
        .count();
    Some(if depth == 0 {
        ".".to_owned()
    } else {
        vec![".."; depth].join("/")
    })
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
