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
//! 6. The snapshot `remote/surface.snapshot.json` holds the protocol numbers,
//!    the rules and a hash of each binding type (section 7.5).
//! 7. Each function of `Confirm` reads the JSON of the real Rust types.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use ai_chatrooms::commands::COMMAND_NAMES;
use ai_chatrooms::model::{
    AgentDefaults, AgentSettings, ApprovalAnswer, CatchUp, CatchUpKind, NewAgent, NewMember,
    NewRoom, PermissionPreset, ProviderId, ProviderSettings, RoomSettings,
};
use aichatrooms_remote::surface::{
    self, Access, COMMANDS, Confirm, EVENTS, Effect, EventRule, PHONE_COMMANDS,
};
use aichatrooms_remote::wire::{OLDEST_PROTOCOL, PROTOCOL};
use regex::Regex;
use serde_json::{Map, Value, json};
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
];

/// Test 4: a phone command whose body `commands::<name>_with` comes with a
/// later issue. Issue 0.2 adds `app_info_with` and removes the entry. The
/// test fails when a command of this list has its body, so the list only
/// gets shorter.
const BODY_COMES_LATER: &[&str] = &["app_info"];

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

    for (answer, expected) in [
        (ApprovalAnswer::AllowOnce, false),
        (ApprovalAnswer::Deny { reason: None }, false),
        (ApprovalAnswer::AlwaysAllow, true),
    ] {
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

/// The snapshot file, next to the crate.
fn snapshot_path() -> PathBuf {
    manifest_dir().join("remote/surface.snapshot.json")
}

/// The variable that `pnpm remote:snapshot` sets: `write` or `compatible`.
const WRITE_VAR: &str = "AICHATROOMS_REMOTE_SNAPSHOT";

fn rule_text(rule: &surface::CommandRule) -> String {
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
    format!(
        "{access} {effect} confirm={confirm} tells=[{}]",
        rule.tells.join(",")
    )
}

fn event_text(rule: &EventRule) -> &'static str {
    match rule {
        EventRule::Forward => "forward",
        EventRule::ForwardForOpenRoom => "forward_for_open_room",
        EventRule::DesktopOnly(_) => "desktop_only",
    }
}

/// The snapshot of this tree: the protocol numbers, the rule of each command
/// and event (with no text), and the SHA-256 of each file of
/// `src/bindings/`. The phone runs its own copy of the UI and of these
/// files, so each type counts.
fn current_snapshot() -> Value {
    let commands: Map<String, Value> = COMMANDS
        .iter()
        .map(|rule| (rule.name.to_owned(), Value::String(rule_text(rule))))
        .collect();
    let events: Map<String, Value> = EVENTS
        .iter()
        .map(|(name, rule)| {
            (
                (*name).to_owned(),
                Value::String(event_text(rule).to_owned()),
            )
        })
        .collect();
    let mut bindings = Map::new();
    let dir = manifest_dir().join("../src/bindings");
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let Some(name) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".ts"))
        else {
            continue;
        };
        let bytes = fs::read(&path).unwrap();
        let hash: String = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        bindings.insert(name.to_owned(), Value::String(hash));
    }
    assert!(
        bindings.len() > 50,
        "the test finds the bindings in {}",
        dir.display()
    );
    json!({
        "protocol": PROTOCOL,
        "oldestProtocol": OLDEST_PROTOCOL,
        "commands": commands,
        "events": events,
        "bindings": bindings,
    })
}

/// Each key that differs between two snapshots, as `section.key`.
fn differences(old: &Value, new: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for section in [
        "protocol",
        "oldestProtocol",
        "commands",
        "events",
        "bindings",
    ] {
        let (a, b) = (&old[section], &new[section]);
        match (a.as_object(), b.as_object()) {
            (Some(a), Some(b)) => {
                let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
                for key in keys {
                    match (a.get(key), b.get(key)) {
                        (Some(_), None) => out.push(format!("{section}.{key}: removed")),
                        (None, Some(_)) => out.push(format!("{section}.{key}: added")),
                        (x, y) if x != y => out.push(format!("{section}.{key}: changed")),
                        _ => {}
                    }
                }
            }
            _ if a != b => out.push(format!("{section}: {a} -> {b}")),
            _ => {}
        }
    }
    out
}

#[test]
fn the_snapshot_matches_the_protocol() {
    let path = snapshot_path();
    let new = current_snapshot();
    let old: Option<Value> = fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    if old.as_ref() == Some(&new) {
        return;
    }
    let changes = old.as_ref().map_or_else(
        || vec!["no snapshot".to_owned()],
        |old| differences(old, &new),
    );
    let mode = std::env::var(WRITE_VAR).unwrap_or_default();
    if mode == "write" || mode == "compatible" {
        let same_numbers = old.as_ref().is_some_and(|old| {
            old["protocol"] == new["protocol"] && old["oldestProtocol"] == new["oldestProtocol"]
        });
        assert!(
            !same_numbers || mode == "compatible",
            "the protocol changed, and PROTOCOL in remote/src/wire.rs did not:\n{}\n\
             Run `pnpm remote:snapshot -- --compatible` when the change only adds a command, an \
             event or an optional field. Else raise PROTOCOL and run `pnpm remote:snapshot` \
             (docs/design-phone.md, section 7.5).",
            changes.join("\n")
        );
        let text = serde_json::to_string_pretty(&new).unwrap();
        fs::write(&path, format!("{text}\n")).unwrap();
        println!("wrote {} ({} changes)", path.display(), changes.len());
        return;
    }
    panic!(
        "the protocol of the phone differs from remote/surface.snapshot.json:\n{}\n\
         When the change only adds a command, an event or an optional field, run \
         `pnpm remote:snapshot -- --compatible`. Else raise PROTOCOL in remote/src/wire.rs, run \
         `pnpm remote:snapshot`, and say in the PR how long the old protocol works \
         (docs/design-phone.md, section 7.5). After a merge conflict in the snapshot, take \
         either side and run the script again.",
        changes.join("\n")
    );
}
