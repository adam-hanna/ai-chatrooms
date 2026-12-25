//! Issue #361 (PRD 12, "Tauri hardening"; F10 of the review): the content
//! security policy of the bundle and the permissions of the main window are
//! fixed values. A change of either one fails these tests until the change
//! is also made here, on purpose.
//!
//! #459 (`docs/design-agent-view.md`, section 3.2): the permissions of the
//! agent windows (`agent-<member id>`) are fixed values too. An agent window
//! gets only the app commands of [`AGENT_WINDOW_GRANTS`], from any capability
//! file, and the two event permissions of `capabilities/agent.json`.
//!
//! `devCsp` (the dev run) can differ: Vite needs inline styles and its web
//! socket. The bundle uses only `csp`.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

/// The production content security policy, one directive on each line.
const BUNDLE_CSP: &[(&str, &str)] = &[
    ("base-uri", "'none'"),
    ("connect-src", "ipc: http://ipc.localhost"),
    ("default-src", "'self'"),
    ("font-src", "'self'"),
    ("form-action", "'none'"),
    ("frame-ancestors", "'none'"),
    ("img-src", "'self' data:"),
    ("object-src", "'none'"),
    ("script-src", "'self'"),
    ("style-src", "'self'"),
];

/// The permissions of `capabilities/main.json`, in the order of the file.
/// Each one is a permission of a plugin or of the Tauri core. No app command
/// goes here (`tests/ipc.rs`), and no opener, dialog, shell, file system,
/// HTTP, process or notification permission (`AGENTS.md`).
const MAIN_PERMISSIONS: &[&str] = &["core:event:allow-listen", "core:event:allow-unlisten"];

/// #459: the permissions of `capabilities/agent.json`, in the order of the
/// file. The same rules as [`MAIN_PERMISSIONS`].
const AGENT_PERMISSIONS: &[&str] = &["core:event:allow-listen", "core:event:allow-unlisten"];

/// #459: the app commands of an agent window, as the generated
/// `capabilities/agent-commands.json` grants them. A fixed value on purpose:
/// a new command in the `agent_window_commands!` list of
/// `src/command_list.rs` fails this test until it is also added here.
const AGENT_WINDOW_GRANTS: &[&str] = &[
    "allow-get-agent",
    // #459, issue 5 (d): the room events of the room of its own member.
    "allow-read-room-events",
    "allow-read-transcript",
    "allow-read-turn",
    "allow-stop-turn",
];

/// The label pattern of the agent windows.
const AGENT_WINDOWS: &str = "agent-*";

/// The capabilities of the windows: the generated `commands` (the app
/// commands of `src/command_list.rs`, for the main window), `main`, the
/// generated `agent-commands` (#459, the agent list) and `agent`.
const CAPABILITIES: &[&str] = &["commands", "main", "agent-commands", "agent"];

/// Each capability file: the two that git holds and the two that `build.rs`
/// generates.
const CAPABILITY_FILES: &[&str] = &[
    "capabilities/agent-commands.json",
    "capabilities/agent.json",
    "capabilities/commands.json",
    "capabilities/main.json",
];

/// The keys that a capability file can have. No `webviews`, `remote`,
/// `local` or `platforms`: they widen or change what the capability covers.
const CAPABILITY_KEYS: &[&str] = &[
    "$schema",
    "description",
    "identifier",
    "permissions",
    "windows",
];

/// The hosts that the bundle can reach: the IPC of Tauri only.
const ALLOWED_SOURCES: &[&str] = &["'self'", "'none'", "data:", "ipc:", "http://ipc.localhost"];

fn read_json(relative: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
    let text = std::fs::read_to_string(&path).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn security() -> Value {
    read_json("tauri.conf.json")["app"]["security"].clone()
}

/// The directives of a CSP object of `tauri.conf.json`.
fn directives(csp: &Value) -> BTreeMap<String, String> {
    csp.as_object()
        .expect("the CSP is an object of directives")
        .iter()
        .map(|(name, value)| {
            let value = value.as_str().expect("each directive is a text");
            (name.clone(), value.to_owned())
        })
        .collect()
}

/// Each rule that a CSP breaks: `'unsafe-inline'`, `'unsafe-eval'`, any
/// other `'unsafe-…'` or a wildcard, and each source that is not in
/// [`ALLOWED_SOURCES`] (a remote host, `https:`, `blob:`).
fn csp_problems(csp: &BTreeMap<String, String>) -> Vec<String> {
    let mut problems = Vec::new();
    for (name, value) in csp {
        for source in value.split_whitespace() {
            let lower = source.to_ascii_lowercase();
            if lower.starts_with("'unsafe-") || lower.contains('*') {
                problems.push(format!("{name}: {source}"));
            } else if !ALLOWED_SOURCES.contains(&lower.as_str()) {
                problems.push(format!("{name}: {source} is not an allowed source"));
            }
        }
    }
    problems
}

fn main_permissions(capability: &Value) -> Vec<String> {
    capability["permissions"]
        .as_array()
        .expect("a capability has a list of permissions")
        .iter()
        .map(|permission| match permission {
            Value::String(name) => name.clone(),
            // An entry with a scope: the identifier and the scope, so that a
            // new scope also fails the test.
            other => other.to_string(),
        })
        .collect()
}

#[test]
fn the_bundle_csp_is_the_fixed_policy() {
    let csp = directives(&security()["csp"]);
    let expected: BTreeMap<String, String> = BUNDLE_CSP
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    assert_eq!(
        csp, expected,
        "the CSP of the bundle in tauri.conf.json changed. PRD 12, \"Tauri hardening\": change it \
         only on purpose, and change BUNDLE_CSP in this test too"
    );
    assert_eq!(csp_problems(&csp), Vec::<String>::new());
}

#[test]
fn the_bundle_keeps_its_csp_and_its_two_capabilities() {
    let security = security();
    // No other key of `app.security`: for example
    // `dangerousDisableAssetCspModification` or an asset protocol scope
    // changes what the webview can load.
    let mut keys: Vec<&str> = security
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["capabilities", "csp", "devCsp"]);
    let capabilities: Vec<&str> = security["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect();
    assert_eq!(capabilities, CAPABILITIES);
    // The capability files in the folder: `agent.json` and `main.json` only
    // (`commands.json` and `agent-commands.json` are generated and ignored
    // by git, so the build makes them again).
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
    let mut files: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name != "commands.json" && name != "agent-commands.json")
        .collect();
    files.sort();
    assert_eq!(files, ["agent.json", "main.json"]);
}

/// True when a window pattern of a capability covers the window `label`.
/// Tauri matches the pattern as a glob; the files of this app use only a
/// name or a name with one `*` at the end. Each other `*` covers each label
/// here, so that the check stays strict.
fn covers(pattern: &str, label: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) if !prefix.contains('*') => label.starts_with(prefix),
        Some(_) => true,
        None if pattern.contains('*') => true,
        None => pattern == label,
    }
}

fn windows(capability: &Value) -> Vec<String> {
    capability["windows"]
        .as_array()
        .expect("a capability has a list of windows")
        .iter()
        .map(|window| window.as_str().unwrap().to_owned())
        .collect()
}

/// Each problem of `capabilities` for an agent window: an app command (a
/// permission with no `:`) that is not in [`AGENT_WINDOW_GRANTS`] in a
/// capability that covers a label `agent-<X>`, and a permission of a plugin
/// or of the core that is not in [`AGENT_PERMISSIONS`].
fn agent_window_problems(capabilities: &[(&str, Value)]) -> Vec<String> {
    let mut problems = Vec::new();
    for (file, capability) in capabilities {
        let agent = windows(capability)
            .iter()
            .any(|pattern| covers(pattern, "agent-m1"));
        if !agent {
            continue;
        }
        for permission in main_permissions(capability) {
            let allowed = if permission.contains(':') {
                AGENT_PERMISSIONS.contains(&permission.as_str())
            } else {
                AGENT_WINDOW_GRANTS.contains(&permission.as_str())
            };
            if !allowed {
                problems.push(format!("{file}: {permission} for an agent window"));
            }
        }
    }
    problems
}

fn each_capability() -> Vec<(&'static str, Value)> {
    CAPABILITY_FILES
        .iter()
        .map(|file| (*file, read_json(file)))
        .collect()
}

/// #459 (section 3.2): an agent window gets only the agent list and the two
/// event permissions, from each capability file. The main window keeps
/// each app command and the permissions of `main.json`.
#[test]
fn an_agent_window_has_exactly_the_listed_permissions() {
    let capabilities = each_capability();
    assert_eq!(agent_window_problems(&capabilities), Vec::<String>::new());
    for (file, capability) in &capabilities {
        let mut keys: Vec<&str> = capability
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        for key in &keys {
            assert!(CAPABILITY_KEYS.contains(key), "{file} has the key {key}");
        }
        assert!(
            !windows(capability).iter().any(|pattern| pattern == "*"),
            "{file} must not cover each window"
        );
    }
    let agent = read_json("capabilities/agent.json");
    assert_eq!(
        main_permissions(&agent),
        AGENT_PERMISSIONS,
        "capabilities/agent.json changed. Grant only what the agent window uses, and change \
         AGENT_PERMISSIONS in this test on purpose"
    );
    assert_eq!(windows(&agent), [AGENT_WINDOWS]);
    let generated = read_json("capabilities/agent-commands.json");
    assert_eq!(
        main_permissions(&generated),
        AGENT_WINDOW_GRANTS,
        "the agent window list of src/command_list.rs changed. Change AGENT_WINDOW_GRANTS in \
         this test on purpose"
    );
    assert_eq!(windows(&generated), [AGENT_WINDOWS]);
    // The main window: the generated commands capability covers only
    // `main`, and no agent window.
    let commands = read_json("capabilities/commands.json");
    assert_eq!(windows(&commands), ["main"]);
    assert!(!covers("main", "agent-m1"));
}

#[test]
fn the_main_window_has_exactly_the_listed_permissions() {
    let capability = read_json("capabilities/main.json");
    assert_eq!(
        main_permissions(&capability),
        MAIN_PERMISSIONS,
        "capabilities/main.json changed. Grant only what the UI uses, and change \
         MAIN_PERMISSIONS in this test on purpose"
    );
    assert_eq!(capability["windows"], serde_json::json!(["main"]));
    assert!(
        capability.get("remote").is_none(),
        "main.json must not grant a remote URL"
    );
}

/// The changes of the review (F10) fail the checks: inline script, a remote
/// host, and the opener plugin.
#[test]
fn the_checks_find_the_changes_of_the_review() {
    let fixed: BTreeMap<String, String> = BUNDLE_CSP
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    let changed = [
        ("script-src", "'self' 'unsafe-inline'"),
        ("script-src", "'self' 'unsafe-eval'"),
        ("script-src", "'self' https://example.invalid"),
        (
            "connect-src",
            "ipc: http://ipc.localhost https://example.invalid",
        ),
        ("img-src", "'self' data: https:"),
        ("style-src", "'self' 'unsafe-inline'"),
        ("default-src", "*"),
    ];
    for (name, value) in changed {
        let mut csp = fixed.clone();
        csp.insert(name.to_owned(), value.to_owned());
        assert!(!csp_problems(&csp).is_empty(), "{name}: {value}");
        assert_ne!(csp, fixed);
    }

    let mut capability = read_json("capabilities/main.json");
    capability["permissions"]
        .as_array_mut()
        .unwrap()
        .push(Value::String("opener:default".to_owned()));
    assert_ne!(main_permissions(&capability), MAIN_PERMISSIONS);
}

/// #459: each change that gives an agent window more fails the check: an
/// app command outside the list in the generated file or in `agent.json`,
/// a plugin permission, and a window pattern of another file that covers
/// the agent windows.
#[test]
fn the_checks_find_each_wider_grant_to_an_agent_window() {
    let fixed = each_capability();
    let index = |name: &str| {
        fixed
            .iter()
            .position(|(file, _)| file.ends_with(name))
            .unwrap()
    };
    let push = |capabilities: &mut Vec<(&str, Value)>, at: usize, permission: &str| {
        capabilities[at].1["permissions"]
            .as_array_mut()
            .unwrap()
            .push(Value::String(permission.to_owned()));
    };
    for (file, permission) in [
        ("/agent-commands.json", "allow-post-message"),
        ("/agent-commands.json", "allow-set-repo-trust"),
        ("/agent.json", "allow-answer-approval"),
        ("/agent.json", "core:webview:allow-create-webview-window"),
        ("/agent.json", "opener:default"),
    ] {
        let mut changed = fixed.clone();
        push(&mut changed, index(file), permission);
        assert!(
            !agent_window_problems(&changed).is_empty(),
            "{file}: {permission}"
        );
    }
    for (file, pattern) in [
        ("/commands.json", "*"),
        ("/commands.json", "agent-*"),
        ("/commands.json", "a*"),
        ("/commands.json", "agent-m1"),
    ] {
        let mut changed = fixed.clone();
        changed[index(file)].1["windows"]
            .as_array_mut()
            .unwrap()
            .push(Value::String(pattern.to_owned()));
        assert!(
            !agent_window_problems(&changed).is_empty(),
            "{file}: {pattern}"
        );
    }
    assert!(covers("agent-*", "agent-m1"));
    assert!(!covers("agent-*", "main"));
    assert!(covers("*", "agent-m1"));
}
