//! The tests that force a decision for each command and each event
//! (`docs/design-phone.md`, sections 5.1 and 7.5).
//!
//! 1. The names of `aichatrooms_remote::surface::COMMANDS` equal
//!    `commands::COMMAND_NAMES`, in both directions.
//! 2. The names of `surface::EVENTS` equal the event constants of
//!    `src/events.rs`, in both directions.
//! 3. Each change names an event of `EVENTS`, or says why no other screen
//!    needs one.
//! 4. The macro list `with_phone_commands!` equals the `Phone` entries, and
//!    each phone command has a body `commands::<name>_with`. The bridge
//!    (issue 2.1) makes one arm for each name of the list, so there a missing
//!    body does not compile.
//! 5. A fixed list in this file names each command that a phone must never
//!    get. It equals the set of `DesktopOnly` commands exactly.
//! 6. The snapshot `remote/surface.snapshot.txt` holds the protocol numbers,
//!    the rule of each command and event, a hash of each binding file, and a
//!    sample of each frame and constant of the wire (section 7.5).
//! 7. Each function of `Confirm` reads the JSON of the real Rust types.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use ai_chatrooms::commands::COMMAND_NAMES;
use ai_chatrooms::model::{
    AgentDefaults, AgentSettings, ApprovalAnswer, CatchUp, CatchUpKind, NewAgent, NewMember,
    NewRoom, PermissionPreset, ProviderId, ProviderSettings, RoomSettings,
};
use ai_chatrooms::shell_line::{CHOICE_EXACT, CHOICE_FIRST_WORD, CHOICE_FIRST_WORDS};
use aichatrooms_remote::surface::{
    self, Access, COMMANDS, Confirm, EVENTS, Effect, EventRule, PHONE_COMMANDS,
};
use aichatrooms_remote::wire::{OLDEST_PROTOCOL, PROTOCOL};
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The file that holds the rules.
const SURFACE_FILE: &str = "src-tauri/remote/src/surface.rs";

/// Test 5: each command that a phone must never get (design-phone 5.2 and
/// 5.4, `docs/design-updater.md`, section 4.2). A change of this list is a
/// change on purpose, in a review.
const NEVER_ON_A_PHONE: &[&str] = &[
    // design-phone 5.2
    "choose_cli_path",
    "clear_cli_path",
    "export_room",
    "reveal_data_dir",
    "send_test_notification",
    // The updater (design-updater 4.2)
    "cancel_update",
    "check_for_update",
    "confirm_update",
    "delete_database_copies",
    "dismiss_update_result",
    "get_update_status",
    "open_release_page",
    "set_update_settings",
    "skip_update",
    "start_update",
    // Remote access (design-phone 5.4)
    "begin_pairing",
    "cancel_pairing",
    "get_remote_access",
    "revoke_phone",
    "set_remote_access",
];

/// Test 4: a phone command whose body `commands::<name>_with` comes with a
/// later issue. Issue 0.2 added `app_info_with` and removed its entry. The
/// test fails when a command of this list has its body, so the list only
/// gets shorter.
const BODY_COMES_LATER: &[&str] = &[];

fn manifest_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn sorted(names: impl IntoIterator<Item = impl Into<String>>) -> BTreeSet<String> {
    names.into_iter().map(Into::into).collect()
}

/// The names of `left` that are not in `right`.
fn missing(left: &BTreeSet<String>, right: &BTreeSet<String>) -> Vec<String> {
    left.difference(right).cloned().collect()
}

/// The event names of `src/events.rs`: each `pub const NAME: &str = "..."`,
/// as the frontend test reads them.
fn event_constants() -> BTreeSet<String> {
    let source = fs::read_to_string(manifest_dir().join("src/events.rs")).unwrap();
    let constant =
        Regex::new(r#"(?m)^\s*pub\s+const\s+\w+\s*:\s*&str\s*=\s*"([^"]+)"\s*;"#).unwrap();
    let names = sorted(
        constant
            .captures_iter(&source)
            .map(|found| found[1].to_owned()),
    );
    assert!(
        names.len() >= 10,
        "the test finds the event constants: {names:?}"
    );
    names
}

#[test]
fn each_command_has_one_entry_in_the_surface() {
    let commands = sorted(COMMAND_NAMES.iter().copied());
    let rules = sorted(COMMANDS.iter().map(|rule| rule.name));
    let new = missing(&commands, &rules);
    assert!(
        new.is_empty(),
        "these commands have no entry in the surface: {new:?}. Add a CommandRule for each one to \
         {SURFACE_FILE} (docs/design-phone.md, section 5): can a phone call it, is it a read or a \
         change, which events tell the other screens, and does the phone ask for a proof. A phone \
         command also goes into the macro list with_phone_commands! of the same file."
    );
    let gone = missing(&rules, &commands);
    assert!(
        gone.is_empty(),
        "the surface has entries for commands that do not exist: {gone:?}. Remove them from \
         {SURFACE_FILE}."
    );
    assert_eq!(
        COMMANDS.len(),
        COMMAND_NAMES.len(),
        "one entry for each command"
    );
}

#[test]
fn each_event_has_one_entry_in_the_surface() {
    let constants = event_constants();
    let rules = sorted(EVENTS.iter().map(|(name, _)| *name));
    let new = missing(&constants, &rules);
    assert!(
        new.is_empty(),
        "these events have no entry in the surface: {new:?}. Add an EventRule for each one to \
         EVENTS in {SURFACE_FILE} (docs/design-phone.md, section 5.3). An event that does not go \
         through EventSink is DesktopOnly (section 6.2)."
    );
    let gone = missing(&rules, &constants);
    assert!(
        gone.is_empty(),
        "the surface has entries for events that do not exist: {gone:?}. Remove them from \
         {SURFACE_FILE}."
    );
}

#[test]
fn each_change_tells_the_other_screens_or_says_why_not() {
    let events = sorted(EVENTS.iter().map(|(name, _)| *name));
    let mut errors = Vec::new();
    for rule in COMMANDS {
        for event in rule.tells {
            if !events.contains(*event) {
                errors.push(format!("{}: {event} is not an event", rule.name));
            }
        }
        match (rule.effect, rule.tells.is_empty(), rule.why_silent) {
            (Effect::Change, true, None) => errors.push(format!(
                "{}: a change with no event needs why_silent",
                rule.name
            )),
            (Effect::Change, false, Some(_)) => errors.push(format!(
                "{}: a change with events has no why_silent",
                rule.name
            )),
            (Effect::Read, false, _) | (Effect::Read, _, Some(_)) => errors.push(format!(
                "{}: a read has no events and no why_silent",
                rule.name
            )),
            _ => {}
        }
    }
    assert!(
        errors.is_empty(),
        "fix these entries in {SURFACE_FILE} (docs/design-phone.md, section 5.1):\n{}",
        errors.join("\n")
    );
}

#[test]
fn the_macro_list_has_each_phone_command_and_each_has_a_body() {
    let phone = sorted(
        COMMANDS
            .iter()
            .filter(|rule| rule.phone())
            .map(|rule| rule.name),
    );
    let list = sorted(PHONE_COMMANDS.iter().copied());
    assert!(
        list == phone,
        "with_phone_commands! in {SURFACE_FILE} must list exactly the Phone entries of COMMANDS. \
         Add: {:?}. Remove: {:?}.",
        missing(&phone, &list),
        missing(&list, &phone)
    );

    let body = Regex::new(r"\bpub\s+(?:async\s+)?fn\s+(\w+)_with\b").unwrap();
    let mut bodies = BTreeSet::new();
    for entry in fs::read_dir(manifest_dir().join("src/commands")).unwrap() {
        let source = fs::read_to_string(entry.unwrap().path()).unwrap();
        bodies.extend(body.captures_iter(&source).map(|found| found[1].to_owned()));
    }
    let later = sorted(BODY_COMES_LATER.iter().copied());
    let lacking: Vec<&String> = phone
        .iter()
        .filter(|name| !bodies.contains(*name) && !later.contains(*name))
        .collect();
    assert!(
        lacking.is_empty(),
        "these phone commands have no body commands::<name>_with(&Core, ..), which the bridge \
         calls (docs/design-phone.md, section 4.2): {lacking:?}"
    );
    let arrived: Vec<&String> = later.iter().filter(|name| bodies.contains(*name)).collect();
    assert!(
        arrived.is_empty(),
        "these commands have their body now: remove them from BODY_COMES_LATER in this file: \
         {arrived:?}"
    );
}

#[test]
fn the_desktop_only_commands_are_exactly_the_fixed_list() {
    let desktop = sorted(
        COMMANDS
            .iter()
            .filter(|rule| matches!(rule.access, Access::DesktopOnly(_)))
            .map(|rule| rule.name),
    );
    let fixed = sorted(NEVER_ON_A_PHONE.iter().copied());
    assert!(
        desktop == fixed,
        "the DesktopOnly commands of {SURFACE_FILE} differ from NEVER_ON_A_PHONE in \
         tests/remote_surface.rs (only in the surface: {:?}; only in the list: {:?}). Change \
         both on purpose (docs/design-phone.md, section 5.1).",
        missing(&desktop, &fixed),
        missing(&fixed, &desktop)
    );
    for rule in COMMANDS {
        if let Access::DesktopOnly(why) = rule.access {
            assert!(!why.trim().is_empty(), "{}: say why", rule.name);
        }
    }
    for (name, rule) in EVENTS {
        if let EventRule::DesktopOnly(why) = rule {
            assert!(!why.trim().is_empty(), "{name}: say why");
        }
    }
}

// ---------------------------------------------------------------------------
// Test 7: the functions of `Confirm` and the real types

fn agent(preset: PermissionPreset) -> NewAgent {
    NewAgent {
        name: "a".into(),
        role: "r".into(),
        about: String::new(),
        provider: ProviderId::from("p"),
        model: None,
        effort: None,
        prompt: String::new(),
        is_moderator: false,
        worktree: false,
        permission_preset: preset,
        context_policy: None,
        compact_threshold: None,
    }
}

fn risky(command: &str, args: &Value) -> bool {
    match surface::command(command).unwrap().confirm {
        Confirm::When(rule) => rule(args),
        other => panic!("{command} has {other:?}, not a rule"),
    }
}

#[test]
fn each_confirm_rule_reads_the_json_of_the_real_types() {
    use PermissionPreset::{Ask, EditWorktree, FullAuto};
    for (preset, expected) in [(Ask, false), (EditWorktree, false), (FullAuto, true)] {
        let member = NewMember {
            agent: agent(preset),
            catch_up: CatchUp {
                kind: CatchUpKind::None,
                count: 0,
            },
            adopt: None,
        };
        assert_eq!(
            risky("add_member", &json!({ "roomId": "r", "member": member })),
            expected
        );

        let room = NewRoom {
            name: "n".into(),
            brief: String::new(),
            repo_path: "/repo".into(),
            base_branch: None,
            settings: RoomSettings::default(),
            agents: vec![agent(Ask), agent(preset)],
            moderator: None,
            full_auto: false,
        };
        assert_eq!(risky("create_room", &json!({ "spec": room })), expected);
        // The room switch of #500 alone asks, also with agents on Ask.
        let switched = NewRoom {
            agents: vec![agent(Ask)],
            full_auto: true,
            ..room.clone()
        };
        assert!(risky("create_room", &json!({ "spec": switched })));

        let settings = AgentSettings {
            permission_preset: preset,
            ..AgentSettings::default()
        };
        assert_eq!(
            risky(
                "edit_member",
                &json!({ "memberId": "m", "settings": settings })
            ),
            expected
        );

        let defaults = AgentDefaults {
            permission_preset: preset,
            ..AgentDefaults::default()
        };
        assert_eq!(
            risky("set_agent_defaults", &json!({ "defaults": defaults })),
            expected
        );
    }

    // `on` that is not exactly `false` asks for a proof; so does a `fullAuto`
    // of a new room that is not a bool.
    for on in [json!(null), json!("false"), json!(0)] {
        assert!(risky(
            "set_room_full_auto",
            &json!({ "roomId": "r", "on": on, "expected": false })
        ));
        assert!(risky(
            "create_room",
            &json!({ "spec": { "agents": [], "fullAuto": on } })
        ));
    }

    // Each choice of "Always allow" (#499) makes a rule, also the exact one,
    // so each one asks for a proof.
    let always = [CHOICE_EXACT, CHOICE_FIRST_WORD, CHOICE_FIRST_WORDS].map(|choice| {
        (
            ApprovalAnswer::AlwaysAllow {
                choice: choice.to_owned(),
            },
            true,
        )
    });
    for (answer, expected) in [
        (ApprovalAnswer::AllowOnce, false),
        (ApprovalAnswer::Deny { reason: None }, false),
    ]
    .into_iter()
    .chain(always)
    {
        assert_eq!(
            risky(
                "answer_approval",
                &json!({ "approvalId": "a", "answer": answer })
            ),
            expected
        );
    }

    for on in [false, true] {
        assert_eq!(
            risky(
                "set_api_key_fallback",
                &json!({ "provider": "p", "on": on })
            ),
            on
        );
        assert_eq!(
            risky("set_repo_trust", &json!({ "path": "/x", "trusted": on })),
            on
        );
        // The arguments of `set_room_full_auto(room_id, on, expected)`, with the
        // names that Tauri gives them (camelCase).
        assert_eq!(
            risky(
                "set_room_full_auto",
                &json!({ "roomId": "r", "on": on, "expected": !on })
            ),
            on
        );
        let settings = ProviderSettings {
            api_key_fallback: BTreeMap::from([
                (ProviderId::from("p"), false),
                (ProviderId::from("q"), on),
            ]),
        };
        assert_eq!(
            risky("set_provider_settings", &json!({ "settings": settings })),
            on
        );
    }
}

// ---------------------------------------------------------------------------
// Test 6: the snapshot of section 7.5
//
// The file has one entry on each line, `<key> <value>`, in the order of the
// keys, and no count or hash over everything. So two branches that each add
// a command, an event, a binding type or a frame change other lines, and git
// merges them in most cases (`AGENTS.md`, "Parallel work").

/// The snapshot file, next to the crate.
fn snapshot_path() -> PathBuf {
    manifest_dir().join("remote/surface.snapshot.txt")
}

/// The variable that `pnpm remote:snapshot` sets: `write` or `compatible`.
const WRITE_VAR: &str = "AICHATROOMS_REMOTE_SNAPSHOT";

/// The command for a change that only adds.
const RUN_COMPATIBLE: &str = "pnpm --dir <worktree> remote:snapshot -- --compatible";

/// The command after a raise of `PROTOCOL` in `src-tauri/remote/src/wire.rs`.
const RUN_WRITE: &str = "pnpm --dir <worktree> remote:snapshot";

const HEADER: &str = "\
# The snapshot of the phone protocol (docs/design-phone.md, section 7.5).
# One entry on each line: <key> <value>. Do not edit it by hand.
# A change that only adds: pnpm --dir <worktree> remote:snapshot -- --compatible
# A breaking change: raise PROTOCOL in src-tauri/remote/src/wire.rs, then
# pnpm --dir <worktree> remote:snapshot
# After a merge conflict in this file: keep the lines of develop in each
# conflict, then run the script, so that it compares with develop.
";

/// The data file of the surface in `src/bindings/`: the `command.*` lines
/// already hold its content, so it has no hash line of its own.
const SURFACE_DATA_FILE: &str = aichatrooms_remote::view::SURFACE_FILE;

fn command_text(rule: &surface::CommandRule) -> String {
    let access = if rule.phone() {
        "phone"
    } else {
        "desktop_only"
    };
    let effect = match rule.effect {
        Effect::Read => "read",
        Effect::Change => "change",
    };
    let confirm = match rule.confirm {
        Confirm::Never => "never",
        Confirm::Always => "always",
        Confirm::When(_) => "when",
    };
    format!("{access} {effect} confirm={confirm}")
}

fn event_text(rule: &EventRule) -> &'static str {
    match rule {
        EventRule::Forward => "forward",
        EventRule::ForwardForOpenRoom => "forward_for_open_room",
        EventRule::DesktopOnly(_) => "desktop_only",
    }
}

/// The snapshot of this tree, as `key -> value`:
/// - `protocol` and `oldestProtocol`;
/// - `command.<name>`: can a phone call it, read or change, the proof;
/// - `event.<name>`: the rule of the event;
/// - `binding.<file>`: the SHA-256 of each `.ts` file of `src/bindings/`.
///   The phone runs its own copy of the UI and of these files, and no list in
///   the code maps a command to its types, so each file has a line. Other
///   files (`RemoteSurface.json`, a `.DS_Store` of the OS) have none;
/// - `wire.<key>`: [`aichatrooms_remote::sample::protocol_sample`]: the JSON
///   of each frame variant, the variants of each enum of the wire, each
///   constant of the wire and of pairing, and the cases of the rules that are
///   code.
fn current_snapshot() -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    out.insert("protocol".to_owned(), PROTOCOL.to_string());
    out.insert("oldestProtocol".to_owned(), OLDEST_PROTOCOL.to_string());
    for rule in COMMANDS {
        out.insert(format!("command.{}", rule.name), command_text(rule));
    }
    for (name, rule) in EVENTS {
        out.insert(format!("event.{name}"), event_text(rule).to_owned());
    }
    let dir = manifest_dir().join("../src/bindings");
    let mut files = 0;
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name == SURFACE_DATA_FILE || !name.ends_with(".ts") || !path.is_file() {
            continue;
        }
        let hash: String = Sha256::digest(fs::read(&path).unwrap())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        out.insert(format!("binding.{name}"), hash);
        files += 1;
    }
    assert!(
        files > 50,
        "the test finds the bindings in {}",
        dir.display()
    );
    for (key, value) in aichatrooms_remote::sample::protocol_sample() {
        out.insert(format!("wire.{key}"), value);
    }
    out
}

fn snapshot_text(snapshot: &BTreeMap<String, String>) -> String {
    let mut text = HEADER.to_owned();
    for (key, value) in snapshot {
        text.push_str(key);
        text.push(' ');
        text.push_str(value);
        text.push('\n');
    }
    text
}

/// The entries of a snapshot file, or `None` when it does not read: a
/// line with no space, a key that is there two times, or a merge marker.
fn read_snapshot(text: &str) -> Option<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once(' ')?;
        if out.insert(key.to_owned(), value.to_owned()).is_some() {
            return None;
        }
    }
    Some(out)
}

/// `true` when `old` is a part of `new`: each key of each object of `old` is
/// in `new` with the same value. A frame that only got a new field.
fn json_part_of(old: &Value, new: &Value) -> bool {
    match (old, new) {
        (Value::Object(old), Value::Object(new)) => old
            .iter()
            .all(|(key, value)| new.get(key).is_some_and(|other| json_part_of(value, other))),
        _ => old == new,
    }
}

/// One difference between the snapshot file and the tree, and why an old
/// phone or an old computer breaks with it (`None`: it only adds).
struct Difference {
    line: String,
    breaks: Option<&'static str>,
}

/// `true` when the JSON of `sample` has the field at the path `a.b`.
fn has_path(sample: &str, path: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(sample) else {
        return false;
    };
    let pointer: String = path.split('.').map(|part| format!("/{part}")).collect();
    value.pointer(&pointer).is_some()
}

/// The fields of a `nullable.*` line.
fn field_set(line: Option<&String>) -> BTreeSet<&str> {
    line.map(String::as_str)
        .unwrap_or("-")
        .split(',')
        .filter(|field| *field != "-")
        .collect()
}

/// A `wire.nullable.<Kind>[.<variant>]` line. A field that joins the set and
/// that an old sample of the variant has breaks an old reader, which requires
/// it. A new field may join it. A field that leaves the set breaks an old
/// writer, which can send `null`.
fn nullable_breaks(
    key: &str,
    old: Option<&String>,
    new: Option<&String>,
    old_file: &BTreeMap<String, String>,
) -> Option<&'static str> {
    let (Some(_), Some(_)) = (old, new) else {
        return old.map(|_| "an old writer still sends this frame");
    };
    let (old_set, new_set) = (field_set(old), field_set(new));
    if !old_set.is_subset(&new_set) {
        return Some("an old writer can send null for this field");
    }
    let base = key.trim_start_matches("wire.nullable.");
    let frame = format!("wire.frame.{base}");
    let old_samples: Vec<&String> = old_file
        .iter()
        .filter(|(sample, _)| sample.as_str() == frame || sample.starts_with(&format!("{frame}.")))
        .map(|(_, json)| json)
        .collect();
    let joined_old_field = new_set
        .difference(&old_set)
        .any(|field| old_samples.iter().any(|json| has_path(json, field)));
    joined_old_field.then_some("an old reader requires this field, and a new writer can send null")
}

/// A `wire.close.code.<number>` line: only the number is on the wire. A new
/// number is compatible: a phone treats a code that it does not know as a
/// normal close (section 7.3). A removed number breaks, because the rule is
/// "never renumber, never use a number again". A new name of the same code
/// is compatible; a change of `tries_again` is not.
fn close_code_breaks(old: Option<&String>, new: Option<&String>) -> Option<&'static str> {
    let behaviour = |line: &String| line.split_once(' ').map(|(_, rest)| rest.to_owned());
    match (old, new) {
        (None, Some(_)) => None,
        (Some(old), Some(new)) if behaviour(old) == behaviour(new) => None,
        (Some(_), Some(_)) => Some("an old phone acts on this close code in another way"),
        _ => Some("a close code is never removed or used again"),
    }
}

fn difference(
    key: &str,
    old: Option<&String>,
    new: Option<&String>,
    old_file: &BTreeMap<String, String>,
) -> Difference {
    let line = match (old, new) {
        (Some(_), None) => format!("{key}: removed"),
        (None, Some(new)) => format!("{key}: added ({new})"),
        (Some(old), Some(new)) => format!("{key}: {old} -> {new}"),
        (None, None) => key.to_owned(),
    };
    let was_desktop_only = old.is_some_and(|old| old.starts_with("desktop_only"));
    let breaks = if key.starts_with("binding.") {
        // The author decides: a new optional field, or a type of a desktop
        // command, is compatible.
        None
    } else if key.starts_with("command.") || key.starts_with("event.") {
        match (old, new) {
            (None, Some(_)) => None,
            _ if was_desktop_only => None,
            (Some(_), None) => Some("an old phone calls or gets it"),
            _ => Some("an old phone keeps the old rule (no request ID, or no proof)"),
        }
    } else if key == "wire.variants.CloseCode" {
        // The wire carries the number: the `wire.close.code.*` lines decide.
        None
    } else if key.starts_with("wire.close.code.") {
        close_code_breaks(old, new)
    } else if key.starts_with("wire.close.") && key != "wire.close.stoppingForUpdate" {
        // A line of a close code by its name (issue 0.1): the name is not on
        // the wire.
        None
    } else if key.starts_with("wire.nullable.") {
        nullable_breaks(key, old, new, old_file)
    } else if key.starts_with("wire.variants.") {
        match (old, new) {
            (None, Some(_)) => None,
            _ => {
                Some("an old reader does not know a new name, or an old writer sends a removed one")
            }
        }
    } else if let Some(frame) = key.strip_prefix("wire.frame.") {
        // A new sample is compatible: a new variant also changes its
        // `wire.variants.*` line, and that line breaks.
        let kind = frame.split('.').next().unwrap_or_default();
        match (old, new) {
            (None, Some(_)) => None,
            (Some(old), Some(new)) => {
                let parsed = (
                    serde_json::from_str::<Value>(old),
                    serde_json::from_str::<Value>(new),
                );
                if aichatrooms_remote::sample::decode_frame(kind, old).is_err() {
                    Some(
                        "this build does not read the frame of an old writer (a new field with no \
                         #[serde(default)], a changed type, or a renamed or removed variant)",
                    )
                } else {
                    match parsed {
                        (Ok(old), Ok(new)) if json_part_of(&old, &new) => None,
                        _ => Some("a field was removed, renamed or changed"),
                    }
                }
            }
            _ => Some("an old reader still sends or expects it"),
        }
    } else if key.starts_with("wire.when.") {
        // A rule that asks for a proof in fewer cases is compatible. A
        // command that is gone or no longer `when` changes its own line.
        match (old.map(String::as_str), new.map(String::as_str)) {
            (Some("none"), Some("proof")) => Some("an old phone sends no proof in this case"),
            _ => None,
        }
    } else if key.starts_with("wire.") {
        match (old, new) {
            (None, Some(_)) => None,
            _ => Some("both sides must agree on this value"),
        }
    } else {
        Some("the protocol numbers changed")
    };
    Difference { line, breaks }
}

fn differences(old: &BTreeMap<String, String>, new: &BTreeMap<String, String>) -> Vec<Difference> {
    let keys: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    keys.into_iter()
        .filter(|key| old.get(*key) != new.get(*key))
        .map(|key| difference(key, old.get(key), new.get(key), old))
        .collect()
}

fn listing(changes: &[Difference]) -> String {
    changes
        .iter()
        .map(|change| match change.breaks {
            Some(why) => format!("  {} [breaking: {why}]", change.line),
            None => format!("  {}", change.line),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_snapshot_matches_the_protocol() {
    let path = snapshot_path();
    let new = current_snapshot();
    let mode = std::env::var(WRITE_VAR).unwrap_or_default();
    let Ok(text) = fs::read_to_string(&path) else {
        // The first snapshot.
        assert!(
            mode == "write" || mode == "compatible",
            "src-tauri/remote/surface.snapshot.txt is missing. Run `{RUN_COMPATIBLE}`."
        );
        fs::write(&path, snapshot_text(&new)).unwrap();
        return;
    };
    let old = read_snapshot(&text).unwrap_or_else(|| {
        panic!(
            "src-tauri/remote/surface.snapshot.txt does not read: a merge marker, a key on \
             two lines, or a line with no value. Resolve the conflict: keep the lines of \
             develop in each conflict, then run `{RUN_COMPATIBLE}`, so that the test compares \
             your change with develop."
        )
    });
    if old == new {
        return;
    }
    let changes = differences(&old, &new);
    let numbers_changed = old.get("protocol") != new.get("protocol")
        || old.get("oldestProtocol") != new.get("oldestProtocol");
    let breaking = changes.iter().any(|change| change.breaks.is_some());
    let allowed = match mode.as_str() {
        "write" => numbers_changed,
        "compatible" => !numbers_changed && !breaking,
        _ => false,
    };
    if allowed {
        fs::write(&path, snapshot_text(&new)).unwrap();
        println!("wrote {} ({} changes)", path.display(), changes.len());
        return;
    }
    let what_to_do = if breaking && !numbers_changed {
        format!(
            "A change marked [breaking] breaks an old phone or an old computer. Make the change \
             compatible, or raise PROTOCOL in src-tauri/remote/src/wire.rs, run `{RUN_WRITE}`, \
             and say in the PR how long the old protocol works."
        )
    } else if numbers_changed {
        format!("PROTOCOL or OLDEST_PROTOCOL changed: run `{RUN_WRITE}`.")
    } else {
        format!("The change only adds: run `{RUN_COMPATIBLE}`.")
    };
    panic!(
        "the protocol of the phone differs from src-tauri/remote/surface.snapshot.txt \
         (docs/design-phone.md, section 7.5):\n{}\n{what_to_do}",
        listing(&changes)
    );
}

#[test]
fn the_snapshot_rules_find_each_breaking_change() {
    let entry = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    };
    let breaks = |old: &[(&str, &str)], new: &[(&str, &str)]| -> Vec<bool> {
        differences(&entry(old), &entry(new))
            .iter()
            .map(|change| change.breaks.is_some())
            .collect()
    };
    // Additions of a command, an event, a constant and a binding.
    assert_eq!(
        breaks(
            &[],
            &[
                ("command.x", "phone change confirm=never"),
                ("event.y://z", "forward"),
                ("wire.limit.new", "1"),
                ("binding.X.ts", "aa"),
            ]
        ),
        [false; 4]
    );
    // A removed or changed phone rule breaks; a desktop-only rule does not.
    assert_eq!(
        breaks(&[("command.x", "phone read confirm=never")], &[]),
        [true]
    );
    assert_eq!(
        breaks(
            &[("command.x", "phone read confirm=never")],
            &[("command.x", "phone change confirm=never")]
        ),
        [true]
    );
    assert_eq!(
        breaks(
            &[("command.x", "phone change confirm=never")],
            &[("command.x", "phone change confirm=when")]
        ),
        [true]
    );
    assert_eq!(
        breaks(&[("command.x", "desktop_only read confirm=never")], &[]),
        [false]
    );
    assert_eq!(breaks(&[("event.e", "forward")], &[]), [true]);
    // A frame: a new field with a default is compatible, a renamed field is
    // not, and a new sample alone is compatible.
    let welcome = r#"{"appVersion":"0.2.0","bootId":"b","computerName":"Desk","protocol":1,"type":"welcome"}"#;
    assert_eq!(
        breaks(
            &[("wire.frame.FromComputer.welcome", welcome)],
            &[(
                "wire.frame.FromComputer.welcome",
                r#"{"appVersion":"0.2.0","bootId":"b","computerName":"Desk","extra":1,"protocol":1,"type":"welcome"}"#
            )]
        ),
        [false]
    );
    assert_eq!(
        breaks(
            &[("wire.frame.FromComputer.welcome", welcome)],
            &[(
                "wire.frame.FromComputer.welcome",
                r#"{"app_version":"0.2.0","bootId":"b","computerName":"Desk","protocol":1,"type":"welcome"}"#
            )]
        ),
        [true]
    );
    assert_eq!(
        breaks(&[], &[("wire.frame.FromComputer.welcome.other", welcome)]),
        [false]
    );
    assert_eq!(
        breaks(&[("wire.frame.FromComputer.welcome.other", welcome)], &[]),
        [true]
    );
    // A new required field: the old sample is a part of the new one, but this
    // build does not read it.
    assert_eq!(
        breaks(
            &[(
                "wire.frame.FromPhone.hello",
                r#"{"protocol":1,"type":"hello"}"#
            )],
            &[(
                "wire.frame.FromPhone.hello",
                r#"{"appVersion":"0.2.0","protocol":1,"type":"hello"}"#
            )]
        ),
        [true]
    );
    // A new, removed or renamed variant breaks; a new enum does not.
    assert_eq!(
        breaks(
            &[("wire.variants.UpdateSide", "computer,phone")],
            &[("wire.variants.UpdateSide", "desktop,phone")]
        ),
        [true]
    );
    assert_eq!(
        breaks(
            &[("wire.variants.FromComputer", "unpaired,welcome")],
            &[("wire.variants.FromComputer", "ping,unpaired,welcome")]
        ),
        [true]
    );
    assert_eq!(breaks(&[], &[("wire.variants.New", "a")]), [false]);
    // A required field that becomes optional breaks; a new optional field
    // does not; a field that leaves the set breaks.
    let interest = r#"{"front":true,"room":"r","type":"interest"}"#;
    assert_eq!(
        breaks(
            &[
                ("wire.frame.FromPhone.interest", interest),
                ("wire.nullable.FromPhone.interest", "-"),
            ],
            &[
                ("wire.frame.FromPhone.interest", interest),
                ("wire.nullable.FromPhone.interest", "room"),
            ]
        ),
        [true]
    );
    assert_eq!(
        breaks(
            &[
                ("wire.frame.FromPhone.interest", interest),
                ("wire.nullable.FromPhone.interest", "room"),
            ],
            &[
                ("wire.frame.FromPhone.interest", interest),
                ("wire.nullable.FromPhone.interest", "room,tab"),
            ]
        ),
        [false]
    );
    assert_eq!(
        breaks(
            &[("wire.nullable.FromPhone.interest", "room")],
            &[("wire.nullable.FromPhone.interest", "-")]
        ),
        [true]
    );
    assert_eq!(
        breaks(&[], &[("wire.nullable.FromPhone.new", "-")]),
        [false]
    );
    // A close code: only the number is on the wire.
    assert_eq!(
        breaks(&[], &[("wire.close.code.7", "busy tries_again=false")]),
        [false]
    );
    assert_eq!(
        breaks(
            &[("wire.close.code.6", "badFrame tries_again=false")],
            &[("wire.close.code.6", "wrongFrame tries_again=false")]
        ),
        [false]
    );
    assert_eq!(
        breaks(
            &[("wire.close.code.6", "badFrame tries_again=false")],
            &[("wire.close.code.6", "badFrame tries_again=true")]
        ),
        [true]
    );
    assert_eq!(
        breaks(&[("wire.close.code.6", "badFrame tries_again=false")], &[]),
        [true]
    );
    assert_eq!(
        breaks(
            &[("wire.variants.CloseCode", "a,b")],
            &[("wire.variants.CloseCode", "a,b,c")]
        ),
        [false]
    );
    assert_eq!(
        breaks(&[("wire.close.badFrame", "6 tries_again=false")], &[]),
        [false]
    );
    // A rule of a proof that asks in more cases breaks; in fewer, it does not.
    assert_eq!(
        breaks(
            &[("wire.when.x.safe", "none")],
            &[("wire.when.x.safe", "proof")]
        ),
        [true]
    );
    assert_eq!(
        breaks(
            &[("wire.when.x.empty", "proof")],
            &[("wire.when.x.empty", "none")]
        ),
        [false]
    );
    assert_eq!(
        breaks(
            &[("wire.version.sideFor.2", "none")],
            &[("wire.version.sideFor.2", "\"phone\"")]
        ),
        [true]
    );
    // A changed constant breaks.
    assert_eq!(
        breaks(
            &[("wire.limit.pairFrameMax", "4096")],
            &[("wire.limit.pairFrameMax", "8192")]
        ),
        [true]
    );
    // The file reads back, and a merge marker does not read.
    let snapshot = current_snapshot();
    assert_eq!(read_snapshot(&snapshot_text(&snapshot)), Some(snapshot));
    assert_eq!(
        read_snapshot("<<<<<<< HEAD\na 1\n=======\na 2\n>>>>>>> x\n"),
        None
    );
}
