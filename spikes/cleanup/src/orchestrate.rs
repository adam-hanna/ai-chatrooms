//! The test runner. It starts the parent in its own process group, ends it by
//! one exit path, and reports which processes of the agent stay alive.
//!
//! Safety: the runner signals only (a) the parent, which is its direct child
//! and is not reaped yet, and (b) a pid that it saw below that parent or with
//! the marker of this run, after the identity check (pid and start time).

use std::{
    fs::File,
    io::{BufRead, BufReader, Write},
    os::unix::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use spike_cleanup::{
    TOKEN_VAR,
    kill::{self, Identity, Scope},
    procs::{self, Info},
    record,
};

use crate::{Args, agents, logs_dir, random_hex};

#[derive(Debug, Clone)]
pub struct Case {
    pub child: String,
    pub mechanism: String,
    pub scope: String,
    pub exit: String,
    pub isolation: String,
    pub graceful: Option<String>,
    pub model: Option<String>,
    pub warmup: bool,
    pub sweep_after: bool,
    pub record_descendants: bool,
}

/// One process that the runner watches.
#[derive(Debug, Clone)]
struct Tracked {
    role: String,
    info: Info,
    command: String,
    /// Milliseconds from the exit of the parent (or from its action) to the
    /// moment the process was gone. `None`: alive after 5 s.
    gone_ms: Option<u128>,
}

pub struct Outcome {
    pub case: Case,
    pub rows: Vec<Value>,
    pub parent_status: String,
    pub survivors_after_5s: Vec<String>,
    pub swept: Option<bool>,
    pub leftover: Vec<i32>,
    pub facts: Value,
}

/// Remove personal data from a command line: the home directory, the
/// temporary directory, and the token in an MCP URL.
fn scrub(command: &str, rundir: &Path) -> String {
    let mut s = command.replace(&rundir.display().to_string(), "<rundir>");
    if let Ok(tmp) = std::env::temp_dir().canonicalize() {
        s = s.replace(&tmp.display().to_string(), "<tmp>");
    }
    if let Some(home) = std::env::var_os("HOME") {
        s = s.replace(&home.to_string_lossy().to_string(), "~");
    }
    if let Some(at) = s.find("/mcp/") {
        let end = s[at + 5..]
            .find(|c: char| !c.is_ascii_alphanumeric())
            .map_or(s.len(), |n| at + 5 + n);
        s.replace_range(at + 5..end, "<token>");
    }
    s
}

fn role_of(command: &str, standin: &Value, pid: i32, direct_child: i32) -> String {
    for key in ["standin", "same_group", "own_group", "own_session"] {
        if standin[key] == json!(pid) {
            return match key {
                "standin" => "agent (stand-in)".into(),
                other => format!("grandchild {}", other.replace('_', " ")),
            };
        }
    }
    let c = command;
    if c.contains(" watchdog ") {
        "watchdog"
    } else if c.contains(" wrap --trigger") {
        "wrapper"
    } else if c.starts_with("sleep 59")
        || (c.contains("time.sleep(53)") && !c.contains("zsh") && !c.contains("bash"))
    {
        "tool command"
    } else if c.contains("time.sleep(53)") || c.contains("sleep 59") {
        "tool shell"
    } else if c.starts_with("sleep 3611") {
        "MCP helper"
    } else if c.contains("mcp-test-server proxy") {
        "stdio MCP server"
    } else if pid == direct_child {
        "agent"
    } else if c.contains("claude") || c.contains("codex") {
        "agent helper"
    } else {
        "other"
    }
    .to_string()
}

fn lines_of(child: &mut Child) -> Result<Receiver<String>> {
    let stdout = child.stdout.take().context("stdout")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    Ok(rx)
}

fn alive(t: &Tracked) -> bool {
    kill::identity(t.info.pid, t.info.start_sec, t.info.start_usec) == Identity::Same
}

fn codex_config_stamp() -> Option<(u64, std::time::SystemTime)> {
    let home = std::env::var_os("HOME")?;
    let meta = std::fs::metadata(Path::new(&home).join(".codex/config.toml")).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

pub fn run_case(case: &Case) -> Result<Outcome> {
    let id = random_hex(4)?;
    let name = format!("{}-{}-{}-{id}", case.child, case.mechanism, case.exit);
    let rundir = std::env::temp_dir().join(format!("agentrooms-spike18-{id}"));
    std::fs::create_dir_all(&rundir)?;
    let rundir = rundir.canonicalize()?;
    let record_file = rundir.join("record.jsonl");
    let token = random_hex(16)?;
    let exe = std::env::current_exe()?;
    std::fs::create_dir_all(logs_dir()).ok();
    let real = !case.child.starts_with("standin");
    let config_before = codex_config_stamp();

    // A real agent gets a throwaway working directory and the HTTP side of
    // the test MCP server. Its stdio proxy is the MCP server of the agent.
    let mut mcp_server = None;
    let mut mcp_url = None;
    if real {
        agents::make_workdir(&rundir.join("work"))?;
        let bin = exe.parent().context("bin dir")?.join("mcp-test-server");
        let mut server = Command::new(&bin)
            .args(["serve", "--token", &format!("{}=agent", random_hex(16)?)])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("start {}. Run `cargo build` first.", bin.display()))?;
        let rx = lines_of(&mut server)?;
        let line = rx
            .recv_timeout(Duration::from_secs(10))
            .context("mcp-test-server printed nothing")?;
        let v: Value = serde_json::from_str(&line)?;
        mcp_url = Some(v["urls"]["agent"].as_str().context("url")?.to_string());
        mcp_server = Some(server);
    }

    // The parent leads its own process group. Its death, by any path, cannot
    // reach the shell that runs this test.
    let mut cmd = Command::new(&exe);
    cmd.arg("parent")
        .args(["--child", &case.child])
        .args(["--mechanism", &case.mechanism])
        .args(["--scope", &case.scope])
        .args(["--exit", &case.exit])
        .args(["--isolation", &case.isolation])
        .args(["--token", &token])
        .args(["--name", &name])
        .arg("--record")
        .arg(&record_file)
        .arg("--rundir")
        .arg(&rundir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(File::create(
            logs_dir().join(format!("cleanup-{name}-parent.stderr")),
        )?)
        .process_group(0);
    if let Some(g) = &case.graceful {
        cmd.args(["--graceful", g]);
    }
    if let Some(m) = &case.model {
        cmd.args(["--model", m]);
    }
    if let Some(u) = &mcp_url {
        cmd.args(["--mcp-url", u]);
    }
    if case.warmup {
        cmd.arg("--warmup");
    }
    if case.record_descendants {
        cmd.arg("--record-descendants");
    }
    let mut parent = cmd.spawn().context("start the parent")?;
    let parent_pid = parent.id() as i32;
    let mut parent_stdin = parent.stdin.take();
    let rx = lines_of(&mut parent)?;

    // From here on, each early return must clean up. `finish` does that.
    let result = drive_case(
        case,
        &mut parent,
        parent_pid,
        &mut parent_stdin,
        &rx,
        &token,
        &rundir,
        &record_file,
    );

    // Final cleanup. The parent first: it is the direct child of this
    // process and is not reaped yet, so its pid is still its own.
    drop(parent_stdin);
    let mut waited = 0;
    while parent.try_wait()?.is_none() && waited < 20 {
        std::thread::sleep(Duration::from_millis(50));
        waited += 1;
    }
    if parent.try_wait()?.is_none() {
        parent.kill().ok();
        parent.wait().ok();
    }
    let (tracked, parent_status, survivors, swept, facts) = match result {
        Ok(r) => r,
        Err(e) => {
            // Kill by the marker of this run, then report the error.
            kill_marked(&token, &[]);
            if let Some(mut s) = mcp_server {
                s.kill().ok();
                s.wait().ok();
            }
            return Err(e);
        }
    };
    kill_marked(&token, &tracked);
    if let Some(mut s) = mcp_server {
        s.kill().ok();
        s.wait().ok();
    }
    std::thread::sleep(Duration::from_millis(300));
    let mut leftover: Vec<i32> = tracked
        .iter()
        .filter(|t| alive(t))
        .map(|t| t.info.pid)
        .collect();
    leftover.extend(procs::with_env(TOKEN_VAR, &token).iter().map(|p| p.pid));
    leftover.sort_unstable();
    leftover.dedup();

    let rows = tracked
        .iter()
        .map(|t| {
            json!({
                "role": t.role, "pid": t.info.pid, "ppid": t.info.ppid, "pgid": t.info.pgid,
                "sid": t.info.sid, "command": t.command, "gone_ms": t.gone_ms,
            })
        })
        .collect();
    if real && codex_config_stamp() != config_before {
        println!("WARNING: ~/.codex/config.toml changed (size or time) while this case ran");
    }
    std::fs::remove_dir_all(&rundir).ok();
    Ok(Outcome {
        case: case.clone(),
        rows,
        parent_status,
        survivors_after_5s: survivors,
        swept,
        leftover,
        facts,
    })
}

/// SIGKILL each tracked process that is still alive, and each process with
/// the marker of this run. Each signal goes through the identity check.
fn kill_marked(token: &str, tracked: &[Tracked]) {
    for round in 0..3 {
        let mut targets: Vec<Info> = tracked.iter().map(|t| t.info.clone()).collect();
        targets.extend(procs::with_env(TOKEN_VAR, token));
        let mut any = false;
        for t in targets {
            any |= kill::signal_pid(t.pid, t.start_sec, t.start_usec, libc::SIGKILL);
        }
        if !any && round > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

type Driven = (Vec<Tracked>, String, Vec<String>, Option<bool>, Value);

#[allow(clippy::too_many_arguments)]
fn drive_case(
    case: &Case,
    parent: &mut Child,
    parent_pid: i32,
    parent_stdin: &mut Option<std::process::ChildStdin>,
    rx: &Receiver<String>,
    token: &str,
    rundir: &Path,
    record_file: &Path,
) -> Result<Driven> {
    // Wait for READY.
    let limit = Duration::from_secs(if case.warmup { 300 } else { 180 });
    let end = Instant::now() + limit;
    let ready: Value = loop {
        let left = end.saturating_duration_since(Instant::now());
        let line = rx.recv_timeout(left).map_err(|_| {
            anyhow::anyhow!("the parent did not become ready. See logs/cleanup-*-parent.stderr")
        })?;
        if let Some(rest) = line.strip_prefix("READY ") {
            break serde_json::from_str(rest)?;
        }
    };
    let direct_child = ready["agent_pid"].as_i64().unwrap_or(0) as i32;
    let facts = ready["facts"].clone();

    // Snapshot: each process below the parent, and each process with the
    // marker. The watchdog is below the parent also.
    let mut infos = procs::tree(parent_pid);
    infos.retain(|p| p.pid != parent_pid);
    for p in procs::with_env(TOKEN_VAR, token) {
        if !infos.iter().any(|i| i.pid == p.pid) {
            infos.push(p);
        }
    }
    let agent_group = procs::info(direct_child).map(|p| p.pgid);
    let mut tracked: Vec<Tracked> = infos
        .into_iter()
        .map(|info| {
            let command = scrub(&procs::command(info.pid), rundir);
            Tracked {
                role: role_of(&command, &facts, info.pid, direct_child),
                info,
                command: command.chars().take(150).collect(),
                gone_ms: None,
            }
        })
        .collect();
    println!("  processes before the exit (agent group {agent_group:?}):");
    println!(
        "  {:<24} {:>6} {:>6} {:>6} {:>6}  command",
        "role", "pid", "ppid", "pgid", "sid"
    );
    for t in &tracked {
        println!(
            "  {:<24} {:>6} {:>6} {:>6} {:>6}  {}",
            t.role, t.info.pid, t.info.ppid, t.info.pgid, t.info.sid, t.command
        );
    }

    // Start the exit path.
    if let Some(stdin) = parent_stdin.as_mut() {
        stdin.write_all(b"go\n")?;
        stdin.flush()?;
    }
    let direct = matches!(
        case.exit.as_str(),
        "kill-agent" | "kill-group" | "int-agent" | "term-agent" | "close-stdin"
    );
    let parent_status = if direct {
        let line = loop {
            let line = rx
                .recv_timeout(Duration::from_secs(10))
                .context("the parent did not act")?;
            if line.starts_with("ACTED") {
                break line;
            }
        };
        format!("alive ({line})")
    } else {
        if case.exit == "sigterm" || case.exit == "sigkill" {
            std::thread::sleep(Duration::from_millis(300));
            let signal = if case.exit == "sigterm" {
                libc::SIGTERM
            } else {
                libc::SIGKILL
            };
            if parent.try_wait()?.is_some() {
                bail!("the parent exited before the signal");
            }
            // SAFETY: the parent is the direct child of this process and is
            // not reaped (`try_wait` returned `None`). The pid is its own.
            unsafe { libc::kill(parent_pid, signal) };
        }
        let end = Instant::now() + Duration::from_secs(15);
        let status = loop {
            if let Some(status) = parent.try_wait()? {
                break status;
            }
            if Instant::now() > end {
                bail!("the parent did not exit in 15 s");
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        status.to_string()
    };

    // Watch for 5 s.
    let t0 = Instant::now();
    loop {
        for t in tracked.iter_mut() {
            if t.gone_ms.is_none() && !alive(t) {
                t.gone_ms = Some(t0.elapsed().as_millis());
            }
        }
        if tracked.iter().all(|t| t.gone_ms.is_some()) || t0.elapsed() >= Duration::from_secs(5) {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    // A process with the marker that started after the snapshot.
    for p in procs::with_env(TOKEN_VAR, token) {
        if !tracked.iter().any(|t| t.info.pid == p.pid) {
            let command = scrub(&procs::command(p.pid), rundir);
            tracked.push(Tracked {
                role: format!("late: {}", role_of(&command, &facts, p.pid, direct_child)),
                info: p,
                command: command.chars().take(150).collect(),
                gone_ms: None,
            });
        }
    }
    let survivors: Vec<String> = tracked
        .iter()
        .filter(|t| t.gone_ms.is_none())
        .map(|t| t.role.clone())
        .collect();

    // The next start of the core: the startup sweep.
    let mut swept = None;
    if case.sweep_after {
        let reports = kill::sweep(record_file, Scope::Token, None)?;
        for r in &reports {
            println!(
                "  sweep: leader {:?} identity {:?} group_signalled {} pids_signalled {:?} orphans_of_group {:?} refused {:?}",
                r.leader,
                r.leader_identity,
                r.group_signalled,
                r.pids_signalled,
                r.orphans_of_group,
                r.refused
            );
        }
        std::thread::sleep(Duration::from_millis(500));
        swept = Some(tracked.iter().all(|t| !alive(t)));
        let open = record::open_entries(record_file)?;
        println!("  sweep: open entries after it: {}", open.len());
    }
    Ok((tracked, parent_status, survivors, swept, facts))
}

fn print_outcome(o: &Outcome) {
    let c = &o.case;
    println!(
        "CASE child={} mechanism={} scope={} exit={} isolation={} graceful={:?}",
        c.child, c.mechanism, c.scope, c.exit, c.isolation, c.graceful
    );
    println!("  parent: {}   facts: {}", o.parent_status, o.facts);
    for r in &o.rows {
        let gone = match r["gone_ms"].as_u64() {
            Some(ms) => format!("gone after {ms} ms"),
            None => "ALIVE after 5 s".to_string(),
        };
        println!(
            "  {:<24} {:>6}  {}",
            r["role"].as_str().unwrap_or(""),
            r["pid"],
            gone
        );
    }
    if let Some(swept) = o.swept {
        println!("  startup sweep killed all survivors: {swept}");
    }
    println!(
        "  leftover after the final cleanup: {}",
        if o.leftover.is_empty() {
            "none".to_string()
        } else {
            format!("{:?}", o.leftover)
        }
    );
    let line = json!({
        "ts_ms": spike_harness::now_ms().to_string(),
        "case": {"child": c.child, "mechanism": c.mechanism, "scope": c.scope, "exit": c.exit,
                 "isolation": c.isolation, "graceful": c.graceful, "warmup": c.warmup},
        "parent": o.parent_status, "facts": o.facts, "rows": o.rows,
        "survivors_after_5s": o.survivors_after_5s, "swept": o.swept, "leftover": o.leftover,
    });
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs_dir().join("cleanup-results.jsonl"))
    {
        writeln!(f, "{line}").ok();
    }
}

pub fn run(args: &Args) -> Result<()> {
    let case = Case {
        child: args.get("--child").unwrap_or("standin").to_string(),
        mechanism: args.need("--mechanism")?.to_string(),
        scope: args.get("--scope").unwrap_or("group").to_string(),
        exit: args.need("--exit")?.to_string(),
        isolation: args.get("--isolation").unwrap_or("group").to_string(),
        graceful: args.get("--graceful").map(str::to_string),
        model: args.get("--model").map(str::to_string),
        warmup: args.flag("--warmup"),
        sweep_after: args.flag("--sweep-after"),
        record_descendants: args.flag("--record-descendants"),
    };
    let outcome = run_case(&case)?;
    print_outcome(&outcome);
    if !outcome.leftover.is_empty() {
        bail!("processes are still alive: {:?}", outcome.leftover);
    }
    Ok(())
}

fn cell(o: &Outcome, role: &str) -> String {
    o.rows
        .iter()
        .find(|r| r["role"].as_str().is_some_and(|x| x.starts_with(role)))
        .map(|r| match r["gone_ms"].as_u64() {
            Some(ms) => format!("gone, {ms} ms"),
            None => "**alive**".to_string(),
        })
        .unwrap_or_else(|| "-".to_string())
}

/// Each mechanism and each exit path, with the stand-in agent.
pub fn matrix(args: &Args) -> Result<()> {
    let list = |key: &str, default: &str| -> Vec<String> {
        args.get(key)
            .unwrap_or(default)
            .split(',')
            .map(str::to_string)
            .collect()
    };
    let mechanisms = list(
        "--mechanisms",
        "none,group,watchdog-pipe,watchdog-kqueue,wrapper-ppid,wrapper-pipe,wrapper-kqueue",
    );
    let exits = list("--exits", "normal,panic,abort,sigterm,sigkill");
    let scopes = list("--scopes", "group,token");
    let mut table = vec![
        "| Mechanism | Scope | Exit path | Agent | Grandchild, same group | Grandchild, own group | Grandchild, own session |".to_string(),
        "| --- | --- | --- | --- | --- | --- | --- |".to_string(),
    ];
    let mut leftover = Vec::new();
    for mechanism in &mechanisms {
        for scope in &scopes {
            if mechanism == "none" && scope != &scopes[0] {
                continue;
            }
            for exit in &exits {
                let case = Case {
                    child: "standin".into(),
                    mechanism: mechanism.clone(),
                    scope: scope.clone(),
                    exit: exit.clone(),
                    isolation: "group".into(),
                    graceful: None,
                    model: None,
                    warmup: false,
                    sweep_after: false,
                    record_descendants: false,
                };
                let o = run_case(&case)?;
                print_outcome(&o);
                leftover.extend(o.leftover.iter().copied());
                table.push(format!(
                    "| `{mechanism}` | {} | {exit} | {} | {} | {} | {} |",
                    if mechanism == "none" { "-" } else { scope },
                    cell(&o, "agent"),
                    cell(&o, "grandchild same"),
                    cell(&o, "grandchild own group"),
                    cell(&o, "grandchild own session"),
                ));
            }
        }
    }
    println!("\n{}", table.join("\n"));
    if !leftover.is_empty() {
        bail!("processes are still alive: {leftover:?}");
    }
    println!("\nleftover after all cases: none");
    Ok(())
}

/// The startup sweep, shown in two parts.
pub fn sweep_demo() -> Result<()> {
    // Part 1. A SIGKILL of the parent with no mechanism leaves the agent and
    // its grandchildren alive. The sweep at the "next start" kills them.
    println!("Part 1: survivors of a SIGKILL run");
    let o = run_case(&Case {
        child: "standin".into(),
        mechanism: "none".into(),
        scope: "group".into(),
        exit: "sigkill".into(),
        isolation: "group".into(),
        graceful: None,
        model: None,
        warmup: false,
        sweep_after: true,
        record_descendants: false,
    })?;
    print_outcome(&o);
    if o.survivors_after_5s.len() != 4 || o.swept != Some(true) || !o.leftover.is_empty() {
        bail!("part 1 failed");
    }

    // Part 2. The record holds the pid of a live process that is not ours:
    // the recorded start time is different. The sweep must refuse.
    println!("\nPart 2: a recorded pid that another process has now");
    let dir = std::env::temp_dir().join(format!("agentrooms-spike18-{}", random_hex(4)?));
    std::fs::create_dir_all(&dir)?;
    let record_file = dir.join("record.jsonl");
    let mut unrelated = Command::new("sleep").arg("30").spawn()?;
    let pid = unrelated.id() as i32;
    let info = procs::info(pid).context("sleep")?;
    record::append(
        &record_file,
        &json!({
            "event": "started", "token": random_hex(16)?, "pid": pid, "pgid": info.pgid,
            "start_sec": info.start_sec - 100, "start_usec": info.start_usec,
            "lstart": "Thu Jan  1 00:00:00 1970", "comm": "claude",
        }),
    )?;
    let reports = kill::sweep(&record_file, Scope::Token, None)?;
    for r in &reports {
        println!(
            "  sweep: leader {:?} identity {:?} group_signalled {} pids_signalled {:?}\n  refused: {:?}",
            r.leader, r.leader_identity, r.group_signalled, r.pids_signalled, r.refused
        );
    }
    std::thread::sleep(Duration::from_millis(300));
    let still_alive = unrelated.try_wait()?.is_none();
    println!("  the unrelated `sleep` is alive after the sweep: {still_alive}");
    unrelated.kill().ok();
    unrelated.wait().ok();
    std::fs::remove_dir_all(&dir).ok();
    if !still_alive || reports.len() != 1 || reports[0].leader_identity != Some(Identity::Reused) {
        bail!("part 2 failed");
    }
    // The cost of the two scans that the sweep uses.
    let t = Instant::now();
    let count = procs::all().len();
    let all_ms = t.elapsed().as_micros();
    let t = Instant::now();
    let marked = procs::with_env(TOKEN_VAR, "no-such-token").len();
    println!(
        "\nscan cost: facts of {count} processes in {all_ms} us; marker scan of all processes in {} us (found {marked})",
        t.elapsed().as_micros()
    );
    println!("\nsweep-demo: pass");
    Ok(())
}
