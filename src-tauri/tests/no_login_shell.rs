//! The login-shell guard of each test build (issue #139).
//!
//! The probe of the login shell runs the rc files of the user. In a test
//! build it refuses each probe that lacks a `HOME` or a `ZDOTDIR` of its own
//! (`docs/design.md`, section 6). A unit test is a test build by
//! `cfg(test)`. An integration test and a doctest build the library with no
//! `cfg(test)`, so the self dev-dependency of `Cargo.toml` gives them the
//! feature `no-login-shell`. These tests show that the guard holds with no
//! `AICHATROOMS_NO_LOGIN_SHELL` (a direct `cargo test`, an IDE runner), and
//! that a normal build (`cargo run`, `tauri dev`, the bundle) does not get the
//! feature.
//!
//! Rule 5 of `tests/architecture.rs` permits `probe_login_shell` in this file
//! only. Each probe here runs with a recording stand-in `SHELL`, so a broken
//! guard starts the stand-in, never a real shell.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use ai_chatrooms::cli_env::{ProbeError, probe};

/// The name of the guard variable. The child test runs without it.
const GUARD_VAR: &str = "AICHATROOMS_NO_LOGIN_SHELL";

/// The test that the child of this binary runs.
const INNER: &str = "inner_probe_with_no_guard_variable";

#[test]
fn an_integration_test_is_a_test_build() {
    assert!(probe::refused_by_this_build());
}

#[test]
fn an_integration_test_gets_disabled_with_no_guard_variable() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("started");
    let shell = dir.path().join("recording-shell");
    std::fs::write(
        &shell,
        format!("#!/bin/sh\necho started >> '{}'\n", record.display()),
    )
    .unwrap();
    let status = Command::new("/bin/chmod")
        .arg("755")
        .arg(&shell)
        .status()
        .unwrap();
    assert!(status.success());

    // The child runs the inner test of this binary with no guard variable,
    // the stand-in as `SHELL`, and the real `HOME` of the test process.
    let output = Command::new(std::env::current_exe().unwrap())
        .args([INNER, "--exact", "--ignored", "--nocapture"])
        .env_remove(GUARD_VAR)
        .env("SHELL", &shell)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{text}");
    assert!(
        text.contains("1 passed"),
        "the inner test did not run: {text}"
    );
    assert!(
        !Path::new(&record).exists(),
        "the probe started the stand-in shell"
    );
}

/// Runs only as the child of `an_integration_test_gets_disabled_with_no_guard_variable`.
#[tokio::test]
#[ignore = "the child of an_integration_test_gets_disabled_with_no_guard_variable"]
async fn inner_probe_with_no_guard_variable() {
    assert_eq!(std::env::var_os(GUARD_VAR), None);
    let result = ai_chatrooms::cli_env::probe_login_shell(Duration::from_secs(5)).await;
    assert_eq!(result.unwrap_err(), ProbeError::Disabled);
}

/// The features of the crate in a resolve of `cargo tree` with these edges.
fn features_of_the_crate(edges: &str) -> String {
    let output = Command::new(env!("CARGO"))
        .args([
            "tree",
            "--manifest-path",
            concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"),
            "--locked",
            "--offline",
            "--edges",
            edges,
            "--format",
            "{p} [{f}]",
            "--depth",
            "0",
        ])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    text.lines().next().unwrap_or_default().to_owned()
}

#[test]
fn a_normal_build_keeps_the_probe_and_a_test_build_does_not() {
    // `no-dev` is the resolve of `cargo build`, `cargo run` and the bundle.
    let normal = features_of_the_crate("no-dev");
    assert!(normal.starts_with("ai-chatrooms "), "{normal}");
    assert!(
        normal.ends_with("[]"),
        "a normal build has a feature: {normal}"
    );
    // With the dev-dependencies: the resolve of `cargo test`.
    let test = features_of_the_crate("all");
    assert!(test.contains("no-login-shell"), "{test}");
}
