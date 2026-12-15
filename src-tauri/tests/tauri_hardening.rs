//! Issue #361 (PRD 12, "Tauri hardening"; F10 of the review): the content
//! security policy of the bundle and the permissions of the main window are
//! fixed values. A change of either one fails these tests until the change
//! is also made here, on purpose.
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

/// The capabilities of the window: the generated `commands` (the app
/// commands of `src/command_list.rs`) and `main`.
const CAPABILITIES: &[&str] = &["commands", "main"];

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
        .expect("main.json has a list of permissions")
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
    // The capability files in the folder: `main.json` only (`commands.json`
    // is generated and ignored by git, so the build makes it again).
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
    let mut files: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name != "commands.json")
        .collect();
    files.sort();
    assert_eq!(files, ["main.json"]);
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
