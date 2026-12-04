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
//! only. The one probe here runs only in a child process that the parent test
//! starts with a recording stand-in `SHELL` and a throwaway `HOME`, `ZDOTDIR`
//! and `XDG_CONFIG_HOME` in a temporary directory that it made. The inner test
//! checks this before the probe, and runs no probe in a direct run or with
//! `--include-ignored`, so a broken guard can start only the stand-in.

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

/// The variable that gives the child the directory that the parent made.
const CHILD_DIR_VAR: &str = "AICHATROOMS_GUARD_TEST_DIR";

/// The file that the parent writes in that directory.
const PARENT_MARK: &str = "parent-of-the-guard-test";

/// The stand-in shell in that directory.
const STAND_IN: &str = "recording-shell";

/// The throwaway home in that directory.
const HOME_DIR: &str = "home";

#[test]
fn an_integration_test_gets_disabled_with_no_guard_variable() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("started");
    let shell = dir.path().join(STAND_IN);
    let home = dir.path().join(HOME_DIR);
    std::fs::create_dir(&home).unwrap();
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
    std::fs::write(dir.path().join(PARENT_MARK), "").unwrap();

    // The child runs the inner test of this binary with no guard variable,
    // the stand-in as `SHELL`, and a throwaway home, so that a broken guard
    // can start only the stand-in, with no file of the user.
    let output = Command::new(std::env::current_exe().unwrap())
        .args([INNER, "--exact", "--ignored", "--nocapture"])
        .env_remove(GUARD_VAR)
        .env_remove("ENV")
        .env_remove("BASH_ENV")
        .env(CHILD_DIR_VAR, dir.path())
        .env("SHELL", &shell)
        .env("HOME", &home)
        .env("ZDOTDIR", &home)
        .env("XDG_CONFIG_HOME", &home)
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
    assert!(text.contains("the probe gave Disabled"), "{text}");
    assert!(
        !Path::new(&record).exists(),
        "the probe started the stand-in shell"
    );
}

/// The directory of the parent, when this process is the child of
/// `an_integration_test_gets_disabled_with_no_guard_variable` and its
/// environment holds only the throwaway values of the parent. `None` in
/// each other run (a direct run, `--include-ignored`).
fn parent_dir() -> Option<std::path::PathBuf> {
    let dir = std::path::PathBuf::from(std::env::var_os(CHILD_DIR_VAR)?);
    let temp = std::env::temp_dir().canonicalize().ok()?;
    let canonical = dir.canonicalize().ok()?;
    let home = dir.join(HOME_DIR);
    let is =
        |name: &str, value: &Path| std::env::var_os(name).as_deref() == Some(value.as_os_str());
    let ok = canonical.starts_with(&temp)
        && dir.join(PARENT_MARK).is_file()
        && is("SHELL", &dir.join(STAND_IN))
        && is("HOME", &home)
        && is("ZDOTDIR", &home)
        && is("XDG_CONFIG_HOME", &home)
        && std::env::var_os("ENV").is_none()
        && std::env::var_os("BASH_ENV").is_none()
        && std::env::var_os(GUARD_VAR).is_none();
    ok.then_some(dir)
}

/// Runs the probe only as the child of
/// `an_integration_test_gets_disabled_with_no_guard_variable`. In each other
/// run it starts no process and passes, so that a direct run or
/// `--include-ignored` can never run the shell of the user.
#[tokio::test]
#[ignore = "the child of an_integration_test_gets_disabled_with_no_guard_variable"]
async fn inner_probe_with_no_guard_variable() {
    if parent_dir().is_none() {
        println!("not the child of the guard test: no probe runs");
        return;
    }
    let result = ai_chatrooms::cli_env::probe_login_shell(Duration::from_secs(5)).await;
    assert_eq!(result.unwrap_err(), ProbeError::Disabled);
    println!("the probe gave Disabled");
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
