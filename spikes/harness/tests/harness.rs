//! Tests with stand-in children. No test here starts a real agent CLI.

use std::time::Duration;

use serde_json::json;
use spike_harness::{
    Child, ChildSpec, Line,
    fixture::{self, Meta, Recording},
};

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A stand-in child that prints the NAMES of its environment variables.
fn env_names_child() -> ChildSpec {
    ChildSpec::new("/bin/sh").args(["-c", "env | cut -d= -f1"])
}

async fn stdout_text(mut child: Child) -> Vec<String> {
    child.close_stdin();
    let mut lines = Vec::new();
    while let Some(line) = child.recv_timeout(Duration::from_secs(10)).await {
        lines.push(line.raw());
    }
    child.wait().await.unwrap();
    lines
}

#[tokio::test]
async fn child_does_not_get_api_key_variables() {
    // The parent (this test process) has all the variables. A child inherits
    // the environment of its parent, thus the stand-in gets them unless the
    // harness removes them.
    //
    // Safety: no other test in this binary reads these variables.
    unsafe {
        for name in spike_harness::env::all_api_key_vars() {
            std::env::set_var(name, "stand-in-value-not-a-key");
        }
        std::env::set_var("HARNESS_TEST_MARKER", "1");
    }
    let count = spike_harness::env::all_api_key_vars().len();
    assert_eq!(spike_harness::env::api_key_vars_in_parent().len(), count);

    let child = Child::spawn(env_names_child()).await.unwrap();
    assert_eq!(child.removed_env.len(), count);
    let names = stdout_text(child).await;

    assert!(
        names.iter().any(|n| n == "HARNESS_TEST_MARKER"),
        "other variables pass"
    );
    for name in spike_harness::env::all_api_key_vars() {
        assert!(!names.iter().any(|n| n == name), "{name} reached the child");
    }

    // The explicit option keeps one variable. Spike #32 uses it.
    let child = Child::spawn(env_names_child().keep_api_key_var("OPENAI_API_KEY"))
        .await
        .unwrap();
    let names = stdout_text(child).await;
    assert!(names.iter().any(|n| n == "OPENAI_API_KEY"));
    assert!(!names.iter().any(|n| n == "ANTHROPIC_API_KEY"));
}

#[tokio::test]
async fn json_lines_round_trip_and_are_logged() {
    let dir = scratch("jsonl");
    let log = dir.join("child.log");
    // `cat` returns each stdin line. It stands in for a CLI that speaks JSONL.
    let mut child = Child::spawn(ChildSpec::new("/bin/cat").log(&log))
        .await
        .unwrap();

    child
        .send(&json!({ "type": "ping", "n": 1 }))
        .await
        .unwrap();
    assert_eq!(
        child.recv_timeout(Duration::from_secs(5)).await,
        Some(Line::Json(json!({ "type": "ping", "n": 1 })))
    );

    child.send_raw("not json").await.unwrap();
    assert_eq!(
        child.recv_timeout(Duration::from_secs(5)).await,
        Some(Line::Text("not json".into()))
    );

    child.close_stdin();
    assert!(child.wait().await.unwrap().success());

    let text = std::fs::read_to_string(&log).unwrap();
    let entries: Vec<serde_json::Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let dirs: Vec<&str> = entries.iter().map(|e| e["dir"].as_str().unwrap()).collect();
    assert!(dirs.contains(&"in") && dirs.contains(&"out") && dirs.contains(&"meta"));
    assert!(entries.iter().all(|e| e["ts_ms"].as_str().is_some()));
    assert!(
        !text.contains("stand-in-value-not-a-key"),
        "the log holds no environment value"
    );
}

#[tokio::test]
async fn kill_stops_a_child_that_does_not_exit() {
    let mut child = Child::spawn(ChildSpec::new("/bin/sleep").args(["600"]))
        .await
        .unwrap();
    assert!(child.pid().is_some());
    let status = child.kill().await.unwrap();
    assert!(!status.success());
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(status.signal(), Some(9));
}

#[tokio::test]
async fn fixture_recorder_writes_stdout_and_meta() {
    let root = scratch("fixtures");
    let spec = ChildSpec::new("/bin/sh").args([
        "-c",
        r#"cat >/dev/null; echo '{"type":"init"}'; echo '{"type":"result",  "ok": true}'; echo warn >&2"#,
    ]);
    let dir = fixture::record(
        &root,
        Recording {
            cli: "standin".into(),
            version: "1.2.3 (Stand In)".into(),
            spec,
            stdin: Some("the prompt".into()),
            timeout: Duration::from_secs(10),
        },
    )
    .await
    .unwrap();

    assert_eq!(dir, root.join("standin-1.2.3"));
    let stdout = std::fs::read_to_string(dir.join("stdout.jsonl")).unwrap();
    // Byte for byte: the key order and the spacing of the child stay.
    assert_eq!(
        stdout,
        "{\"type\":\"init\"}\n{\"type\":\"result\",  \"ok\": true}\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("stderr.txt")).unwrap(),
        "warn"
    );
    let meta: Meta =
        serde_json::from_str(&std::fs::read_to_string(dir.join("meta.json")).unwrap()).unwrap();
    assert_eq!(meta.cli, "standin");
    assert_eq!(meta.version, "1.2.3 (Stand In)");
    assert_eq!(meta.exit_code, Some(0));
    assert_eq!(meta.stdout_lines, 2);
    assert_eq!(meta.args[0], "-c");
}
