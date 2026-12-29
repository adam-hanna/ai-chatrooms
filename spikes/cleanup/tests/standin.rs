//! Tests with stand-in processes only (`sleep`, and the `standin` role of the
//! spike binary). No test starts an agent CLI.
//!
//! Each test signals only a process that it started itself.

use std::{
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use spike_cleanup::{
    TOKEN_VAR,
    kill::{self, Identity, Scope},
    procs, record,
};

const BIN: &str = env!("CARGO_BIN_EXE_spike-cleanup");

fn run(args: &[&str]) -> String {
    let out = Command::new(BIN)
        .arg("run")
        .args(args)
        .output()
        .expect("start the spike binary");
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "run {args:?} failed: {text}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text.contains("leftover after the final cleanup: none"),
        "{text}"
    );
    text
}

/// The result line of one role, for example `gone after 3 ms`.
fn result_of<'a>(text: &'a str, role: &str) -> &'a str {
    let case = text.split("CASE ").nth(1).expect("CASE block");
    case.lines()
        .find(|l| l.trim_start().starts_with(role))
        .unwrap_or_else(|| panic!("no line for {role} in {text}"))
}

fn gone(text: &str, role: &str) -> bool {
    result_of(text, role).contains("gone after")
}

fn wait_gone(pid: i32, sec: u64, usec: u64) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if kill::identity(pid, sec, usec) != Identity::Same {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn group_kill_at_normal_exit_stops_the_group_and_not_an_escaped_grandchild() {
    let text = run(&[
        "--mechanism",
        "group",
        "--scope",
        "group",
        "--exit",
        "normal",
    ]);
    assert!(gone(&text, "agent (stand-in)"));
    assert!(gone(&text, "grandchild same group"));
    assert!(!gone(&text, "grandchild own group"));
    assert!(!gone(&text, "grandchild own session"));
}

#[test]
fn group_kill_with_the_marker_scan_stops_all_on_panic_and_sigterm() {
    for exit in ["panic", "sigterm"] {
        let text = run(&["--mechanism", "group", "--scope", "token", "--exit", exit]);
        for role in [
            "agent (stand-in)",
            "grandchild same",
            "grandchild own group",
            "grandchild own session",
        ] {
            assert!(gone(&text, role), "{exit}: {role}: {text}");
        }
    }
}

#[test]
fn group_kill_in_the_parent_does_nothing_on_sigkill() {
    let text = run(&[
        "--mechanism",
        "group",
        "--scope",
        "token",
        "--exit",
        "sigkill",
    ]);
    assert!(!gone(&text, "agent (stand-in)"));
    assert!(!gone(&text, "grandchild same group"));
}

#[test]
fn watchdog_and_wrapper_stop_all_on_sigkill_of_the_parent() {
    let mechanisms = [
        "watchdog-pipe",
        "watchdog-kqueue",
        "wrapper-ppid",
        "wrapper-pipe",
        "wrapper-kqueue",
    ];
    for mechanism in mechanisms {
        let text = run(&[
            "--mechanism",
            mechanism,
            "--scope",
            "token",
            "--exit",
            "sigkill",
        ]);
        for role in [
            "agent (stand-in)",
            "grandchild same",
            "grandchild own group",
            "grandchild own session",
        ] {
            assert!(gone(&text, role), "{mechanism}: {role}: {text}");
        }
    }
}

#[test]
fn startup_sweep_kills_survivors_and_refuses_a_reused_pid() {
    let out = Command::new(BIN).arg("sweep-demo").output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("startup sweep killed all survivors: true"));
    assert!(text.contains("the unrelated `sleep` is alive after the sweep: true"));
}

#[test]
fn sweep_after_the_agent_is_gone_needs_the_recorded_descendants() {
    // The stand-in exits when the parent dies. Its three grandchildren stay.
    let base = [
        "--child",
        "standin-eof",
        "--mechanism",
        "none",
        "--exit",
        "sigkill",
        "--sweep-after",
    ];
    let text = run(&base);
    assert!(gone(&text, "agent (stand-in)"));
    // The sweep finds the grandchild in the group of the dead agent, and not
    // the two that left the group.
    assert!(text.contains("identity Some(Gone)"), "{text}");
    assert!(
        text.contains("startup sweep killed all survivors: false"),
        "{text}"
    );

    let mut args = base.to_vec();
    args.push("--record-descendants");
    let text = run(&args);
    assert!(
        text.contains("startup sweep killed all survivors: true"),
        "{text}"
    );
}

#[test]
fn exact_identity_check_and_the_lstart_check() {
    let mut child = Command::new("sleep").arg("30").spawn().unwrap();
    let pid = child.id() as i32;
    let info = procs::info(pid).unwrap();
    let lstart = procs::lstart(pid).unwrap();

    assert_eq!(
        kill::identity(pid, info.start_sec, info.start_usec),
        Identity::Same
    );
    // One microsecond of difference is a different process for the exact
    // check.
    assert_eq!(
        kill::identity(pid, info.start_sec, info.start_usec + 1),
        Identity::Reused
    );
    // The lstart check has a resolution of 1 s and a tolerance. A process
    // that started 4 s before the recorded time passes it.
    assert_eq!(kill::identity_by_lstart(pid, &lstart, 5), Identity::Same);

    // The verified signal refuses a wrong start time and accepts the right one.
    assert!(!kill::signal_pid(
        pid,
        info.start_sec,
        info.start_usec + 1,
        libc::SIGKILL
    ));
    assert!(child.try_wait().unwrap().is_none());
    assert!(kill::signal_pid(
        pid,
        info.start_sec,
        info.start_usec,
        libc::SIGKILL
    ));
    child.wait().unwrap();
    assert_eq!(
        kill::identity(pid, info.start_sec, info.start_usec),
        Identity::Gone
    );
    assert_eq!(kill::identity_by_lstart(pid, &lstart, 5), Identity::Gone);
}

#[test]
fn group_kill_needs_the_identity_of_the_leader() {
    // `sh` leads a new group and starts a `sleep` in it.
    let mut leader = Command::new("/bin/sh")
        .args(["-c", "sleep 41 & wait"])
        .stdin(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = leader.id() as i32;
    let info = procs::info(pid).unwrap();
    assert_eq!(info.pgid, pid);
    // Wait for the `sleep`.
    let end = Instant::now() + Duration::from_secs(5);
    let member = loop {
        if let Some(m) = procs::tree(pid).into_iter().find(|p| p.pid != pid) {
            break m;
        }
        assert!(Instant::now() < end, "no sleep below sh");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(member.pgid, pid);

    assert!(!kill::signal_group(
        pid,
        info.start_sec + 7,
        info.start_usec,
        libc::SIGKILL
    ));
    assert!(leader.try_wait().unwrap().is_none());
    assert_eq!(
        kill::identity(member.pid, member.start_sec, member.start_usec),
        Identity::Same
    );

    assert!(kill::signal_group(
        pid,
        info.start_sec,
        info.start_usec,
        libc::SIGKILL
    ));
    leader.wait().unwrap();
    assert!(wait_gone(member.pid, member.start_sec, member.start_usec));
}

#[test]
fn marker_scan_finds_a_marked_process_but_not_an_apple_system_binary() {
    let token = format!("test-{}-{}", std::process::id(), spike_harness::now_ms());
    // The stand-in is a binary of this workspace. It starts three `sleep`
    // processes, which inherit the marker. One of them leads a new session.
    let mut marked = Command::new(BIN)
        .arg("standin")
        .env(TOKEN_VAR, &token)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = marked.id() as i32;
    let end = Instant::now() + Duration::from_secs(5);
    while procs::tree(pid).len() < 4 {
        assert!(
            Instant::now() < end,
            "the stand-in did not start its children"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let tree = procs::tree(pid);
    let mut plain = Command::new("sleep").arg("44").spawn().unwrap();

    let found = procs::with_env(TOKEN_VAR, &token);
    assert!(found.iter().any(|p| p.pid == pid), "{found:?}");
    assert!(!procs::env_has(plain.id() as i32, TOKEN_VAR, &token));
    // macOS does not show the environment of an Apple system binary such as
    // `/bin/sleep`, `/bin/sh` or `/bin/zsh` to another process. Thus the
    // marker scan does not find the three `sleep` children, although they
    // have the marker. The process tree finds them.
    #[cfg(target_os = "macos")]
    assert_eq!(found.len(), 1, "{found:?}");

    for p in &tree {
        assert!(kill::signal_pid(
            p.pid,
            p.start_sec,
            p.start_usec,
            libc::SIGKILL
        ));
    }
    plain.kill().unwrap();
    marked.wait().unwrap();
    plain.wait().unwrap();
    for p in &tree {
        assert!(wait_gone(p.pid, p.start_sec, p.start_usec));
    }
}

#[test]
fn record_file_keeps_only_open_entries() {
    let dir = std::env::temp_dir().join(format!(
        "agentrooms-spike18-test-{}",
        spike_harness::now_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("record.jsonl");
    let mut a = Command::new("sleep").arg("45").spawn().unwrap();
    let mut b = Command::new("sleep").arg("46").spawn().unwrap();

    record::spawning(&file, "tok-a").unwrap();
    let entry = record::started(&file, "tok-a", a.id() as i32).unwrap();
    assert!(entry.start_sec.is_some() && entry.lstart.is_some());
    record::spawning(&file, "tok-b").unwrap();
    record::started(&file, "tok-b", b.id() as i32).unwrap();
    // The core died between `spawning` and `started`.
    record::spawning(&file, "tok-c").unwrap();
    // A line that is not complete.
    std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .and_then(|mut f| std::io::Write::write_all(&mut f, b"{\"event\":\"start"))
        .unwrap();
    record::ended(&file, "tok-a").unwrap();

    let open = record::open_entries(&file).unwrap();
    let tokens: Vec<&str> = open.iter().map(|e| e.token.as_str()).collect();
    assert!(
        tokens.contains(&"tok-b") && tokens.contains(&"tok-c"),
        "{tokens:?}"
    );
    assert!(
        open.iter()
            .find(|e| e.token == "tok-c")
            .unwrap()
            .pid
            .is_none()
    );

    // The sweep kills `b` (open) and not `a` (ended under control).
    let reports = kill::sweep(&file, Scope::Token, None).unwrap();
    assert!(reports.iter().any(|r| r.leader == Some(b.id() as i32)));
    b.wait().unwrap();
    assert!(
        a.try_wait().unwrap().is_none(),
        "the ended entry was not swept"
    );
    assert!(record::open_entries(&file).unwrap().is_empty());
    a.kill().unwrap();
    a.wait().unwrap();
    std::fs::remove_dir_all(&dir).ok();
}
