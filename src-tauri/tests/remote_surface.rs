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
//!    the rule of each command and event, the arguments of each phone
//!    command, a hash of each binding file, and a sample of each frame and
//!    constant of the wire (section 7.5).
//! 7. Each function of `Confirm` reads the JSON of the real Rust types.
//! 8. The test reads the arguments of each command from the signature of its
//!    `#[tauri::command]` function, and stops at a signature that it does not
//!    read (issue #587).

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
    // The notices file of the desktop package (#605)
    "third_party_notices",
    // Template files (docs/design-template-files.md, section 11)
    "export_template_file",
    "import_template_file",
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
// Test 8: the arguments of each command (issue #587)
//
// The one source is the signature of each `#[tauri::command]` function in
// `src/commands/<area>.rs`. Tauri reads each argument of a call by that
// signature: the key in the JSON is the Rust name in camelCase, and only an
// `Option<T>` may be missing (Tauri reads a missing key as `None`). So the
// list cannot differ from the handler. The phone runs the same UI, which
// sends the same keys. The reader is strict: a form that it does not know
// fails the test, so that it never skips an argument in silence.

/// The folder of the command functions, in the crate.
const COMMANDS_DIR: &str = "src/commands";

/// One argument that the UI, and so the phone, sends to a command.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WireArgument {
    /// The key in the JSON of the call: the Rust name in camelCase.
    name: String,
    /// `false` for an `Option<T>`.
    required: bool,
    /// The Rust type, with no `Option<..>` and no spaces.
    ty: String,
}

/// The types that Tauri gives to a command itself. They are not in the JSON
/// of a call.
const INJECTED: &[&str] = &["State", "AppHandle", "Window", "Webview", "WebviewWindow"];

/// The names that a file imports from `tauri` with `use tauri::Name;` or
/// with a group `use tauri::{A, B};`, also a group over more than one line
/// (rustfmt wraps a long one). The test does not read a nested group
/// (`use tauri::{webview::{..}, State};`): a bare name of [`INJECTED`] then
/// fails, and the error says what to write.
fn tauri_imports(source: &str) -> BTreeSet<String> {
    let single = Regex::new(r"(?m)^\s*use\s+tauri::(\w+)\s*;").unwrap();
    let group = Regex::new(r"(?m)^\s*use\s+tauri::\{([^{}]*)\}\s*;").unwrap();
    let name = Regex::new(r"^\w+$").unwrap();
    let mut out: BTreeSet<String> = single
        .captures_iter(source)
        .map(|found| found[1].to_owned())
        .collect();
    for found in group.captures_iter(source) {
        out.extend(
            found[1]
                .split(',')
                .map(str::trim)
                .filter(|part| name.is_match(part))
                .map(str::to_owned),
        );
    }
    out
}

/// `true` for an argument that Tauri gives itself: a type of [`INJECTED`]
/// with the path `tauri::`, or with its bare name when the file imports
/// that name from `tauri`. A bare name with no such import is an error, so
/// that a wire type with the same name never leaves the line in silence.
fn injected(ty: &str, imports: &BTreeSet<String>) -> Result<bool, String> {
    let shape = Regex::new(r"^(tauri::)?(\w+)(?:<.*>)?$").unwrap();
    let Some(found) = shape.captures(ty) else {
        return Ok(false);
    };
    let name = &found[2];
    if !INJECTED.contains(&name) {
        return Ok(false);
    }
    if found.get(1).is_some() || imports.contains(name) {
        return Ok(true);
    }
    Err(format!(
        "`{ty}` has the name of a type that Tauri gives, but the file does not import `{name}` \
         from tauri in a form that the test reads: write `tauri::{name}`, or import `{name}` \
         with `use tauri::{name};` or in a `use tauri::{{..}}` group with no nested group (not \
         both), or give the type another name"
    ))
}

/// The other arguments that Tauri makes itself. The test does not know how
/// they read the call, so it refuses them.
fn unknown_injection(ty: &str) -> bool {
    Regex::new(r"^(?:tauri::)?(?:ipc::)?(?:Request|InvokeMessage|CommandScope|GlobalScope)\b")
        .unwrap()
        .is_match(ty)
}

/// The index of the bracket that closes the one at the start of `text`.
/// It counts `()`, `[]`, `{}` and `<>`, and skips `->`.
fn closing(text: &str) -> Result<usize, String> {
    let mut open = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        match ch {
            '-' if chars.peek().is_some_and(|(_, next)| *next == '>') => {
                chars.next();
            }
            '(' | '[' | '{' | '<' => open.push(ch),
            ')' | ']' | '}' | '>' => {
                let expected = match open.pop() {
                    Some('(') => ')',
                    Some('[') => ']',
                    Some('{') => '}',
                    Some('<') => '>',
                    _ => return Err(format!("a `{ch}` with no open bracket")),
                };
                if ch != expected {
                    return Err(format!("a `{ch}` where `{expected}` closes the bracket"));
                }
                if open.is_empty() {
                    return Ok(index);
                }
            }
            _ => {}
        }
    }
    Err("a bracket that does not close".to_owned())
}

/// The parts of `text` between the commas that are not in a bracket.
fn top_level_parts(text: &str) -> Result<Vec<&str>, String> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < text.len() {
        let ch = text[index..].chars().next().unwrap();
        if matches!(ch, '(' | '[' | '{' | '<') {
            index += closing(&text[index..])?;
        } else if ch == ',' {
            parts.push(&text[start..index]);
            start = index + 1;
        } else if matches!(ch, ')' | ']' | '}' | '>') {
            return Err(format!("a `{ch}` with no open bracket"));
        }
        index += ch.len_utf8();
    }
    parts.push(&text[start..]);
    Ok(parts
        .into_iter()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect())
}

/// The type with no spaces. A space between two words (`&'a str`,
/// `dyn Trait`) is not a form of a command argument: an error.
fn type_text(ty: &str) -> Result<String, String> {
    let word = |ch: char| ch.is_alphanumeric() || ch == '_' || ch == '\'';
    let mut out = String::new();
    for token in ty.split_whitespace() {
        let joins_words =
            out.chars().last().is_some_and(word) && token.chars().next().is_some_and(word);
        if joins_words {
            return Err(format!("the test does not read the type `{}`", ty.trim()));
        }
        out.push_str(token);
    }
    if out.is_empty() {
        return Err("an argument with no type".to_owned());
    }
    Ok(out)
}

/// The key that Tauri reads for the Rust name of an argument (camelCase, as
/// `heck::ToLowerCamelCase` in `tauri-macros`).
fn wire_name(rust: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for ch in rust.chars() {
        if ch == '_' {
            upper = true;
        } else if upper {
            out.extend(ch.to_uppercase());
            upper = false;
        } else {
            out.push(ch);
        }
    }
    out
}

/// One argument of the signature, or `None` for an argument that Tauri
/// gives itself.
fn wire_argument(param: &str, imports: &BTreeSet<String>) -> Result<Option<WireArgument>, String> {
    let shape = || format!("the argument `{param}` is not `<snake_case name>: <type>`");
    let (name, ty) = param.split_once(':').ok_or_else(shape)?;
    let name = name.trim();
    if !Regex::new(r"^[a-z][a-z0-9]*(?:_[a-z0-9]+)*$")
        .unwrap()
        .is_match(name)
    {
        return Err(shape());
    }
    let ty = type_text(ty)?;
    if injected(&ty, imports)? {
        return Ok(None);
    }
    if unknown_injection(&ty) {
        return Err(format!(
            "the test does not know how Tauri reads `{ty}`: add the rule to tests/remote_surface.rs"
        ));
    }
    if ty.starts_with("std::option::") || ty.starts_with("core::option::") {
        return Err(format!("write `Option<..>`, not `{ty}`"));
    }
    let (required, ty) = match ty
        .strip_prefix("Option<")
        .and_then(|inner| inner.strip_suffix('>'))
    {
        Some(inner) => (false, inner.to_owned()),
        None => (true, ty),
    };
    Ok(Some(WireArgument {
        name: wire_name(name),
        required,
        ty,
    }))
}

/// The name and the parameter text of the function after an attribute.
/// It skips other attributes and comments before it.
fn function_after(rest: &str) -> Result<(String, &str), String> {
    let mut rest = rest.trim_start();
    loop {
        if rest.starts_with("#[") {
            let end = closing(&rest[1..])? + 1;
            rest = rest[end + 1..].trim_start();
        } else if rest.starts_with("//") {
            rest = rest
                .split_once('\n')
                .map_or("", |(_, after)| after)
                .trim_start();
        } else {
            break;
        }
    }
    let head = Regex::new(r"^pub\s+(?:async\s+)?fn\s+([a-z][a-z0-9_]*)\s*").unwrap();
    let found = head
        .captures(rest)
        .ok_or("the attribute is not followed by `pub fn <name>` or `pub async fn <name>`")?;
    let name = found[1].to_owned();
    let mut after = &rest[found[0].len()..];
    if after.starts_with('<') {
        after = after[closing(after)? + 1..].trim_start();
    }
    if !after.starts_with('(') {
        return Err(format!("`fn {name}` has no `(` after its name"));
    }
    let end = closing(after)?;
    Ok((name, &after[1..end]))
}

/// Each `#[tauri::command]` function of a source file, with its arguments
/// on the wire in the order of the signature.
fn parse_commands(file: &str, source: &str) -> Result<Vec<(String, Vec<WireArgument>)>, String> {
    let imports = tauri_imports(source);
    let mut found = Vec::new();
    let mut offset = 0;
    for (index, line) in source.split_inclusive('\n').enumerate() {
        offset += line.len();
        let trimmed = line.trim();
        if !trimmed.starts_with("#[tauri::command") {
            continue;
        }
        let at = format!("{file}:{}", index + 1);
        if trimmed != "#[tauri::command]" {
            return Err(format!(
                "{at}: the test reads only `#[tauri::command]` with no arguments (`rename_all` \
                 changes the names on the wire)"
            ));
        }
        let (name, params) =
            function_after(&source[offset..]).map_err(|why| format!("{at}: {why}"))?;
        if params.contains("/*") || params.contains("//") {
            return Err(format!(
                "{at}: `{name}`: a comment in the signature. Move it above the function: the \
                 test does not read a comment between the arguments"
            ));
        }
        let mut arguments = Vec::new();
        for param in top_level_parts(params).map_err(|why| format!("{at}: {why}"))? {
            if let Some(argument) =
                wire_argument(param, &imports).map_err(|why| format!("{at}: `{name}`: {why}"))?
            {
                arguments.push(argument);
            }
        }
        found.push((name, arguments));
    }
    Ok(found)
}

/// The commands of each file, as `name -> arguments`, and the errors: a
/// file that does not read, and a name that two functions have (two `cfg`
/// copies of one command: the snapshot must not take one of them in
/// silence).
fn merge_commands(
    files: &[(String, String)],
) -> (BTreeMap<String, Vec<WireArgument>>, Vec<String>) {
    let mut out = BTreeMap::new();
    let mut errors = Vec::new();
    for (file, source) in files {
        match parse_commands(file, source) {
            Ok(found) => {
                for (name, arguments) in found {
                    if out.insert(name.clone(), arguments).is_some() {
                        errors.push(format!("{name}: two #[tauri::command] functions"));
                    }
                }
            }
            Err(error) => errors.push(error),
        }
    }
    (out, errors)
}

/// The arguments of each command of `command_list.rs`, from the files of
/// `src/commands/`. Each command is there exactly one time.
fn command_arguments() -> BTreeMap<String, Vec<WireArgument>> {
    let dir = manifest_dir().join(COMMANDS_DIR);
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .collect();
    paths.sort();
    let files: Vec<(String, String)> = paths
        .iter()
        .map(|path| {
            (
                format!(
                    "{COMMANDS_DIR}/{}",
                    path.file_name().unwrap().to_string_lossy()
                ),
                fs::read_to_string(path).unwrap(),
            )
        })
        .collect();
    let (out, errors) = merge_commands(&files);
    assert!(
        errors.is_empty(),
        "the test cannot read the arguments of the commands (docs/design-phone.md, section \
         7.5). Write the function in the form of the other commands:\n{}",
        errors.join("\n")
    );
    let names = sorted(out.keys().cloned());
    let listed = sorted(COMMAND_NAMES.iter().copied());
    assert!(
        names == listed,
        "the #[tauri::command] functions of {COMMANDS_DIR}/ differ from command_list.rs (not \
         found: {:?}; not in the list: {:?})",
        missing(&listed, &names),
        missing(&names, &listed)
    );
    out
}

/// The value of a `command.<name>.args` line: `<name>:<type>` for a
/// required argument and `<name>?:<type>` for an optional one, in the order
/// of the names, or `-`.
fn arguments_text(arguments: &[WireArgument]) -> String {
    let mut by_name: Vec<&WireArgument> = arguments.iter().collect();
    by_name.sort_by(|left, right| left.name.cmp(&right.name));
    let parts: Vec<String> = by_name
        .iter()
        .map(|argument| {
            let mark = if argument.required { "" } else { "?" };
            format!("{}{mark}:{}", argument.name, argument.ty)
        })
        .collect();
    if parts.is_empty() {
        "-".to_owned()
    } else {
        parts.join(" ")
    }
}

/// The arguments of a `command.<name>.args` line, as `name -> (required,
/// type)`, or `None` when the line does not read.
fn read_arguments(text: &str) -> Option<BTreeMap<String, (bool, String)>> {
    if text == "-" {
        return Some(BTreeMap::new());
    }
    let mut out = BTreeMap::new();
    for part in text.split(' ') {
        let (name, ty) = part.split_once(':')?;
        let (name, required) = match name.strip_suffix('?') {
            Some(name) => (name, false),
            None => (name, true),
        };
        if name.is_empty() || ty.is_empty() {
            return None;
        }
        if out
            .insert(name.to_owned(), (required, ty.to_owned()))
            .is_some()
        {
            return None;
        }
    }
    Some(out)
}

/// `true` when the snapshot has the binding file of the type: a
/// `binding.<type>.ts` line. Only then do the binding hashes show a change
/// of the type.
fn has_binding(snapshot: &BTreeMap<String, String>, ty: &str) -> bool {
    snapshot.contains_key(&format!("binding.{ty}.ts"))
}

/// Why a new required argument breaks.
const NEW_ARGUMENT: &str = "an old phone does not send this argument";

/// The same, when the file has `args` lines but none for this phone command.
/// The usual cause is a branch that made the command a phone command before
/// the `args` lines came (#587). The step compares the branch with develop,
/// so it does not hide a real breaking change: the script marks it again.
const NEW_ARGUMENT_NO_OLD_LINE: &str = "an old phone does not send this argument. The file has \
     no `args` line for this phone command. If your branch added the command (or made it a \
     phone command) and develop has no `args` line for it, take the snapshot file of develop \
     (`git checkout origin/develop -- src-tauri/remote/surface.snapshot.txt`) and run the \
     script again: it then compares your branch with develop, and a real breaking change stays \
     marked";

/// The value of one argument in the text of a difference.
fn argument_value(required: bool, ty: &str) -> String {
    let need = if required { "required" } else { "optional" };
    format!("{need} {ty}")
}

/// The differences of the arguments of one phone command, one for each
/// argument (issue #587). Tauri ignores a key that a command does not read.
/// - A new required argument breaks: an old phone does not send it.
/// - A new optional argument is compatible.
/// - A removed argument breaks: an old phone still sends it, and the
///   computer ignores it.
/// - An optional argument that becomes required breaks; a required one that
///   becomes optional is compatible.
/// - A changed type is listed with no mark only when the old type has a
///   binding file in the old snapshot and the new type has one in the new
///   tree: the author decides, as for a binding hash. Each other change of
///   a type breaks (a plain type, an alias such as `Seq`, a `Vec<..>`, a
///   tuple, `serde_json::Value`): no other line shows it.
fn argument_differences(
    key: &str,
    old: &str,
    new: &str,
    old_file: &BTreeMap<String, String>,
    new_file: &BTreeMap<String, String>,
    old_line_missing: bool,
) -> Vec<Difference> {
    let (Some(old_args), Some(new_args)) = (read_arguments(old), read_arguments(new)) else {
        return vec![Difference {
            line: format!("{key}: {old} -> {new}"),
            breaks: Some("the line of the arguments does not read"),
        }];
    };
    let names: BTreeSet<&String> = old_args.keys().chain(new_args.keys()).collect();
    let mut out = Vec::new();
    for name in names {
        let entry = format!("{key}.{name}");
        let (line, breaks) = match (old_args.get(name), new_args.get(name)) {
            (None, Some((required, ty))) => (
                format!("{entry}: added ({})", argument_value(*required, ty)),
                required.then_some(if old_line_missing {
                    NEW_ARGUMENT_NO_OLD_LINE
                } else {
                    NEW_ARGUMENT
                }),
            ),
            (Some(_), None) => (
                format!("{entry}: removed"),
                Some("an old phone still sends this argument, and the computer ignores it"),
            ),
            (Some((old_required, old_ty)), Some((new_required, new_ty))) => {
                if old_required == new_required && old_ty == new_ty {
                    continue;
                }
                let line = format!(
                    "{entry}: {} -> {}",
                    argument_value(*old_required, old_ty),
                    argument_value(*new_required, new_ty)
                );
                let both_bound = has_binding(old_file, old_ty) && has_binding(new_file, new_ty);
                let breaks = if old_ty != new_ty && !both_bound {
                    Some("an old phone sends a value of the old type")
                } else if !old_required && *new_required {
                    Some("an old phone can leave this argument out")
                } else {
                    None
                };
                (line, breaks)
            }
            (None, None) => continue,
        };
        out.push(Difference { line, breaks });
    }
    out
}

#[test]
fn each_command_has_its_arguments() {
    let arguments = command_arguments();
    // Each command of the phone surface has its arguments (also none).
    for rule in COMMANDS.iter().filter(|rule| rule.phone()) {
        assert!(
            arguments.contains_key(rule.name),
            "{}: no arguments found",
            rule.name
        );
    }
    // The forms of the reader are in `the_reader_of_a_signature_is_strict`,
    // with invented names, so that a change of a real command does not edit
    // this test. Here: the tree has each kind.
    assert!(
        arguments.values().any(Vec::is_empty),
        "the test finds a command with no argument"
    );
    assert!(
        arguments
            .values()
            .flatten()
            .any(|argument| argument.required),
        "the test finds a required argument"
    );
    assert!(
        arguments
            .values()
            .flatten()
            .any(|argument| !argument.required),
        "the test finds an optional argument"
    );
}

#[test]
fn the_reader_of_a_signature_is_strict() {
    let one = |source: &str| parse_commands("x.rs", source);
    let read = one(
        "use tauri::{AppHandle, Manager as _, Runtime, State};\n\n#[tauri::command]\n\
         #[allow(clippy::too_many_arguments)]\npub async fn run<R: Runtime>(\n    \
         app: AppHandle<R>,\n    core: State<'_, CoreState>,\n    room_id: RoomId,\n    \
         limit: Option<u32>,\n    pairs: Vec<(String, u32)>,\n    \
         map: BTreeMap<String, Option<u32>>,\n    a2: u32,\n    a: u32,\n    \
         window: tauri::Window,\n) -> Result<(), CommandError> {\n}\n\n\
         #[tauri::command]\npub fn bare() -> u32 { 1 }\n",
    )
    .unwrap();
    assert_eq!(read.len(), 2);
    assert_eq!(read[0].0, "run");
    // In the order of the keys: `a` before `a2` (the text `a2:u32` sorts
    // before `a:u32`).
    assert_eq!(
        arguments_text(&read[0].1),
        "a:u32 a2:u32 limit?:u32 map:BTreeMap<String,Option<u32>> pairs:Vec<(String,u32)> \
         roomId:RoomId"
    );
    assert_eq!(
        (read[1].0.as_str(), arguments_text(&read[1].1)),
        ("bare", "-".to_owned())
    );
    assert_eq!(wire_name("expected_preset"), "expectedPreset");
    assert_eq!(wire_name("part2_id"), "part2Id");

    // A bare name of a type that Tauri gives counts only with its import
    // from `tauri`, on one line.
    for source in [
        "use tauri::Window;\n#[tauri::command]\npub fn a(window: Window) {}\n",
        "use tauri::{State, Webview};\n#[tauri::command]\npub fn a(view: Webview) {}\n",
        "#[tauri::command]\npub fn a(view: tauri::WebviewWindow) {}\n",
        // A group that rustfmt wraps over more than one line.
        "use tauri::{\n    AppHandle, Emitter, Manager as _, Runtime, State, WebviewWindow,\n    \
         ipc::Channel,\n};\n#[tauri::command]\npub fn a(core: State<'_, X>) {}\n",
    ] {
        assert_eq!(
            one(source).unwrap(),
            [("a".to_owned(), Vec::new())],
            "{source}"
        );
    }

    // Each form that the reader does not know fails, with no skip.
    for source in [
        "#[tauri::command(rename_all = \"snake_case\")]\npub fn a(room_id: RoomId) {}\n",
        "#[tauri::command(async)]\npub fn a() {}\n",
        "#[tauri::command]\nfn a(room_id: RoomId) {}\n",
        "#[tauri::command]\npub(crate) fn a() {}\n",
        "#[tauri::command]\npub fn a(mut room_id: RoomId) {}\n",
        "#[tauri::command]\npub fn a((x, y): (u32, u32)) {}\n",
        "#[tauri::command]\npub fn a(roomId: RoomId) {}\n",
        "#[tauri::command]\npub fn a(_room: RoomId) {}\n",
        "#[tauri::command]\npub fn a(#[allow(unused)] room_id: RoomId) {}\n",
        "#[tauri::command]\npub fn a(text: &'a str) {}\n",
        "#[tauri::command]\npub fn a(request: tauri::ipc::Request<'_>) {}\n",
        "#[tauri::command]\npub fn a(limit: std::option::Option<u32>) {}\n",
        "#[tauri::command]\npub fn a(limit: Vec<u32) {}\n",
        "#[tauri::command]\npub fn a(f: fn(u32) -> u32) {}\n",
        "#[tauri::command]\npub fn a(room_id) {}\n",
        "#[tauri::command]\n",
        // A type with the name of a type that Tauri gives, with no import of
        // it from `tauri`.
        "#[tauri::command]\npub fn a(window: Window) {}\n",
        "use crate::model::Window;\n#[tauri::command]\npub fn a(window: Window) {}\n",
        "use tauri::{webview::{Webview}, State};\n#[tauri::command]\npub fn a(core: State<'_, X>) {}\n",
        // A comment in the signature.
        "#[tauri::command]\npub fn a(limit: Option<u32> /*x*/) {}\n",
        "#[tauri::command]\npub fn a(limit: Option</*x*/u32>) {}\n",
        "#[tauri::command]\npub fn a(limit: Option<u32> /* , y: u32 */) {}\n",
        "#[tauri::command]\npub fn a(\n    limit: u32, // x\n) {}\n",
        "#[tauri::command]\npub fn a(limit: Option<u32> // x\n) {}\n",
        "#[tauri::command]\npub fn a(\n    // old: u32,\n    limit: u32,\n) {}\n",
    ] {
        assert!(one(source).is_err(), "the reader must refuse: {source}");
    }
    // The error names the file and the line of the attribute.
    let error = one("\n#[tauri::command]\npub fn a(window: Window) {}\n").unwrap_err();
    assert!(error.starts_with("x.rs:2: "), "{error}");
    // A doc comment that names the attribute is not a command.
    assert!(
        one("/// `#[tauri::command]`\npub fn a() {}\n")
            .unwrap()
            .is_empty()
    );

    // Two functions with one name (two `cfg` copies of one command) are an
    // error, also in two files.
    let command = "#[tauri::command]\npub fn a(room_id: RoomId) {}\n".to_owned();
    for files in [
        vec![("x.rs".to_owned(), format!("{command}{command}"))],
        vec![
            ("x.rs".to_owned(), command.clone()),
            ("y.rs".to_owned(), command.clone()),
        ],
    ] {
        let (_, errors) = merge_commands(&files);
        assert_eq!(errors, ["a: two #[tauri::command] functions"]);
    }
    let (found, errors) = merge_commands(&[("x.rs".to_owned(), command)]);
    assert!(errors.is_empty());
    assert_eq!(arguments_text(&found["a"]), "roomId:RoomId");
}

/// The two signatures of PR #583 (phone issue 1.3), before and after: each
/// gets the new required argument `expected_preset`.
const SIGNATURES_BEFORE_583: &str = "\
use tauri::State;

#[tauri::command]
pub async fn edit_member(
    core: State<'_, CoreState>,
    hold: State<'_, UpdateHold>,
    member_id: MemberId,
    settings: AgentSettings,
) -> Result<MemberView, CommandError> {
}

#[tauri::command]
pub async fn set_agent_defaults(
    core: State<'_, CoreState>,
    defaults: AgentDefaults,
) -> Result<AgentDefaults, CommandError> {
}
";

const SIGNATURES_AFTER_583: &str = "\
use tauri::State;

#[tauri::command]
pub async fn edit_member(
    core: State<'_, CoreState>,
    hold: State<'_, UpdateHold>,
    member_id: MemberId,
    settings: AgentSettings,
    expected_preset: PermissionPreset,
) -> Result<MemberView, CommandError> {
}

#[tauri::command]
pub async fn set_agent_defaults(
    core: State<'_, CoreState>,
    defaults: AgentDefaults,
    expected_preset: PermissionPreset,
) -> Result<AgentDefaults, CommandError> {
}
";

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
/// - `command.<name>.args`: for a phone command, the key and the Rust type of
///   each argument on the wire, with `?` after an optional key (test 8);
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
    let arguments = command_arguments();
    for rule in COMMANDS {
        out.insert(format!("command.{}", rule.name), command_text(rule));
        if rule.phone() {
            out.insert(
                format!("command.{}.args", rule.name),
                arguments_text(&arguments[rule.name]),
            );
        }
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
    let breaks = if is_arguments_key(key) {
        // A first line (a new phone command, a command that was desktop
        // only, or the first snapshot with arguments) and a removed line (the
        // `command.<name>` line decides) only add. A changed line, and a new
        // line of a phone command in a file that has `args` lines
        // (`args_were_recorded`), have their own differences, one for each
        // argument (`argument_differences`).
        None
    } else if key.starts_with("binding.") {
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
        .flat_map(|key| match (old.get(key), new.get(key)) {
            (Some(old_args), Some(new_args)) if is_arguments_key(key) => {
                argument_differences(key, old_args, new_args, old, new, false)
            }
            (None, Some(new_args)) if is_arguments_key(key) && args_were_recorded(key, old) => {
                argument_differences(key, "-", new_args, old, new, true)
            }
            (old_value, new_value) => vec![difference(key, old_value, new_value, old)],
        })
        .collect()
}

/// `true` when the old file should have had the `command.<name>.args` line
/// `key`: it has `args` lines (it is not the first snapshot with arguments),
/// and the command was a phone command. Then a missing old line is a line
/// that somebody removed, and the test compares the new line with `-`.
fn args_were_recorded(key: &str, old: &BTreeMap<String, String>) -> bool {
    let command = key.trim_end_matches(".args");
    old.keys().any(|other| is_arguments_key(other))
        && old
            .get(command)
            .is_some_and(|rule| rule.starts_with("phone"))
}

/// `true` for a `command.<name>.args` line.
fn is_arguments_key(key: &str) -> bool {
    key.strip_prefix("command.")
        .and_then(|rest| rest.strip_suffix(".args"))
        .is_some_and(|name| !name.contains('.'))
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

/// The snapshot entries of a command `x` with the arguments of `args`.
fn args_entry(access: &str, args: &str) -> BTreeMap<String, String> {
    BTreeMap::from([
        (
            "command.x".to_owned(),
            format!("{access} change confirm=never"),
        ),
        ("command.x.args".to_owned(), args.to_owned()),
    ])
}

/// The text of each difference, with `[breaking]` after a breaking one.
fn marked(old: &BTreeMap<String, String>, new: &BTreeMap<String, String>) -> Vec<String> {
    differences(old, new)
        .iter()
        .map(|change| match change.breaks {
            Some(_) => format!("{} [breaking]", change.line),
            None => change.line.clone(),
        })
        .collect()
}

#[test]
fn the_snapshot_rules_find_each_argument_change() {
    let phone = |old: &str, new: &str| marked(&args_entry("phone", old), &args_entry("phone", new));
    // A new required argument breaks.
    assert_eq!(
        phone("roomId:RoomId", "body:String roomId:RoomId"),
        ["command.x.args.body: added (required String) [breaking]"]
    );
    assert_eq!(
        phone("-", "roomId:RoomId"),
        ["command.x.args.roomId: added (required RoomId) [breaking]"]
    );
    // A removed argument breaks.
    assert_eq!(
        phone("body:String roomId:RoomId", "roomId:RoomId"),
        ["command.x.args.body: removed [breaking]"]
    );
    assert_eq!(
        phone("roomId:RoomId", "-"),
        ["command.x.args.roomId: removed [breaking]"]
    );
    // A new optional argument is compatible.
    assert_eq!(
        phone("roomId:RoomId", "limit?:u32 roomId:RoomId"),
        ["command.x.args.limit: added (optional u32)"]
    );
    // An optional argument that becomes required breaks.
    assert_eq!(
        phone("limit?:u32 roomId:RoomId", "limit:u32 roomId:RoomId"),
        ["command.x.args.limit: optional u32 -> required u32 [breaking]"]
    );
    // A required argument that becomes optional is compatible.
    assert_eq!(
        phone("limit:u32 roomId:RoomId", "limit?:u32 roomId:RoomId"),
        ["command.x.args.limit: required u32 -> optional u32"]
    );
    // A changed type: no mark only when the old type has a binding file in
    // the old snapshot and the new type has one in the new tree. Each other
    // change of a type breaks: no other line of the snapshot shows it.
    let typed = |old: &str, new: &str, old_bound: &[&str], new_bound: &[&str]| {
        let bind = |args: &str, bound: &[&str]| {
            let mut map = args_entry("phone", args);
            for ty in bound {
                map.insert(format!("binding.{ty}.ts"), "aa".to_owned());
            }
            map
        };
        marked(&bind(old, old_bound), &bind(new, new_bound))
    };
    let all = ["MemberId", "MessageId", "NewRoom", "RoomId", "RoomSpec"];
    let both = |old: &str, new: &str| typed(old, new, &all, &all);
    assert_eq!(
        both("spec:NewRoom", "spec:RoomSpec"),
        ["command.x.args.spec: required NewRoom -> required RoomSpec"]
    );
    for (old, new, line) in [
        (
            "limit:u32",
            "limit:String",
            "limit: required u32 -> required String",
        ),
        (
            "member:MemberId",
            "member:String",
            "member: required MemberId -> required String",
        ),
        // `Seq` is an alias of `i64`, with no binding file.
        (
            "seq:Seq",
            "seq:RoomId",
            "seq: required Seq -> required RoomId",
        ),
        (
            "seq:Seq",
            "seq:serde_json::Value",
            "seq: required Seq -> required serde_json::Value",
        ),
        (
            "afterSeq?:Seq",
            "afterSeq?:MessageId",
            "afterSeq: optional Seq -> optional MessageId",
        ),
        (
            "ids:Vec<u32>",
            "ids:Vec<String>",
            "ids: required Vec<u32> -> required Vec<String>",
        ),
        (
            "pair:(String,u32)",
            "pair:(u32,String)",
            "pair: required (String,u32) -> required (u32,String)",
        ),
        (
            "specs:Vec<NewRoom>",
            "specs:Vec<RoomSpec>",
            "specs: required Vec<NewRoom> -> required Vec<RoomSpec>",
        ),
    ] {
        assert_eq!(
            both(old, new),
            [format!("command.x.args.{line} [breaking]")],
            "{old} -> {new}"
        );
    }
    // The new type has no binding file in the new tree: breaking.
    assert_eq!(
        typed("spec:NewRoom", "spec:RoomSpec", &["NewRoom"], &["NewRoom"]),
        ["command.x.args.spec: required NewRoom -> required RoomSpec [breaking]"]
    );
    // The old type had no binding file in the old snapshot: breaking.
    assert_eq!(
        typed(
            "spec:NewRoom",
            "spec:RoomSpec",
            &["RoomSpec"],
            &["NewRoom", "RoomSpec"]
        ),
        [
            "binding.NewRoom.ts: added (aa)",
            "command.x.args.spec: required NewRoom -> required RoomSpec [breaking]"
        ]
    );
    // A new binding file of the new type, in the same change: no mark.
    assert_eq!(
        typed(
            "spec:NewRoom",
            "spec:RoomSpec",
            &["NewRoom"],
            &["NewRoom", "RoomSpec"]
        ),
        [
            "binding.RoomSpec.ts: added (aa)",
            "command.x.args.spec: required NewRoom -> required RoomSpec"
        ]
    );
    // Two changes of one command give two lines.
    assert_eq!(
        phone("a:u32 b?:u32", "b?:u32 c?:u32"),
        [
            "command.x.args.a: removed [breaking]",
            "command.x.args.c: added (optional u32)"
        ]
    );
    // A line that does not read breaks.
    assert_eq!(
        phone("a:u32", "a:u32 a?:u32"),
        ["command.x.args: a:u32 -> a:u32 a?:u32 [breaking]"]
    );

    // The first line of a command only adds: a new phone command, a desktop
    // command that a phone can now call, and the first snapshot with
    // arguments (the command line is there, the arguments line is not).
    let first = args_entry("phone", "roomId:RoomId");
    assert_eq!(
        marked(&BTreeMap::new(), &first),
        [
            "command.x: added (phone change confirm=never)",
            "command.x.args: added (roomId:RoomId)"
        ]
    );
    let desktop = BTreeMap::from([(
        "command.x".to_owned(),
        "desktop_only change confirm=never".to_owned(),
    )]);
    assert_eq!(
        marked(&desktop, &first),
        [
            "command.x: desktop_only change confirm=never -> phone change confirm=never",
            "command.x.args: added (roomId:RoomId)"
        ]
    );
    let without_args = BTreeMap::from([(
        "command.x".to_owned(),
        "phone change confirm=never".to_owned(),
    )]);
    assert_eq!(
        marked(&without_args, &first),
        ["command.x.args: added (roomId:RoomId)"]
    );
    // A file that already has `args` lines: a missing line of a phone command
    // is a line that somebody removed, and the new line counts as a change
    // from `-`. A desktop command that a phone can now call still only adds.
    let other = [
        ("command.y", "phone read confirm=never"),
        ("command.y.args", "-"),
    ];
    let with_other = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
        other
            .iter()
            .chain(pairs)
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    };
    let new = with_other(&[
        ("command.x", "phone change confirm=never"),
        ("command.x.args", "limit?:u32 roomId:RoomId"),
    ]);
    assert_eq!(
        marked(
            &with_other(&[("command.x", "phone change confirm=never")]),
            &new
        ),
        [
            "command.x.args.limit: added (optional u32)",
            "command.x.args.roomId: added (required RoomId) [breaking]"
        ]
    );
    // Only this case names the step with the snapshot file of develop.
    let reason = |old: &BTreeMap<String, String>, new: &BTreeMap<String, String>| {
        differences(old, new)
            .into_iter()
            .find_map(|change| change.breaks)
            .unwrap()
    };
    let missing_line = with_other(&[("command.x", "phone change confirm=never")]);
    assert!(
        reason(&missing_line, &new)
            .contains("git checkout origin/develop -- src-tauri/remote/surface.snapshot.txt")
    );
    assert_eq!(
        reason(
            &args_entry("phone", "-"),
            &args_entry("phone", "roomId:RoomId")
        ),
        NEW_ARGUMENT
    );
    assert_eq!(
        marked(
            &with_other(&[("command.x", "desktop_only change confirm=never")]),
            &new
        ),
        [
            "command.x: desktop_only change confirm=never -> phone change confirm=never",
            "command.x.args: added (limit?:u32 roomId:RoomId)"
        ]
    );
    assert_eq!(
        marked(&with_other(&[]), &new),
        [
            "command.x: added (phone change confirm=never)",
            "command.x.args: added (limit?:u32 roomId:RoomId)"
        ]
    );
    // A phone command that becomes desktop only: its command line breaks,
    // and the arguments line goes with no second mark.
    assert_eq!(
        marked(&args_entry("phone", "roomId:RoomId"), &BTreeMap::new()),
        ["command.x: removed [breaking]", "command.x.args: removed"]
    );

    // The real case of PR #583, from its two signatures: the guard reports
    // `expectedPreset` of each command as breaking.
    let snapshot_of = |source: &str| -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for (name, arguments) in parse_commands("pr583.rs", source).unwrap() {
            out.insert(
                format!("command.{name}"),
                "phone change confirm=when".to_owned(),
            );
            out.insert(format!("command.{name}.args"), arguments_text(&arguments));
        }
        out
    };
    let before = snapshot_of(SIGNATURES_BEFORE_583);
    assert_eq!(
        before["command.edit_member.args"],
        "memberId:MemberId settings:AgentSettings"
    );
    assert_eq!(
        marked(&before, &snapshot_of(SIGNATURES_AFTER_583)),
        [
            "command.edit_member.args.expectedPreset: added (required PermissionPreset) \
             [breaking]",
            "command.set_agent_defaults.args.expectedPreset: added (required \
             PermissionPreset) [breaking]"
        ]
    );
}
