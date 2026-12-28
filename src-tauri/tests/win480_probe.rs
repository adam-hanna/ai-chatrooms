//! TEMPORARY probe of issue #480. Not for the merge.
//!
//! `W480_MODE` (manager-sh, raw-sh, manager-native), `W480_SECONDS`,
//! `W480_WORKERS`, `W480_KILLERS`, `W480_BURN`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ai_chatrooms::cli_env::AgentEnv;
use ai_chatrooms::process::platform;
use ai_chatrooms::process::{ChildSpec, GracefulSignal, ProcessManager, ProcessSpawner};
use ai_chatrooms::store::{DATABASE_FILE, Store};
use tokio::io::AsyncReadExt;

fn number(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(default)
}

fn now() -> String {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    format!("{}.{:03}", since.as_secs() % 100_000, since.subsec_millis())
}

fn spec(dir: &Path, program: PathBuf, args: &[&str]) -> ChildSpec {
    let mut vars = BTreeMap::new();
    vars.insert(OsString::from("PATH"), OsString::from("/usr/bin:/bin"));
    if let Some(root) = std::env::var_os("SystemRoot") {
        vars.insert(OsString::from("SystemRoot"), root);
    }
    ChildSpec {
        owner: "w480".into(),
        program,
        args: args.iter().map(OsString::from).collect(),
        env: Arc::new(AgentEnv::from_vars(vars)),
        extra_env: Vec::new(),
        cwd: dir.to_path_buf(),
        graceful: GracefulSignal::Term,
    }
}

#[derive(Default)]
struct Stats {
    starts: AtomicU64,
    bad: AtomicU64,
    slow: AtomicU64,
    spawn_errors: AtomicU64,
    kills: AtomicU64,
    times: Mutex<Vec<u64>>,
}

/// What one start gave: the output, the error output, the exit code, and the
/// facts at the end of the output.
struct Seen {
    pid: u32,
    out: String,
    err: String,
    code: Option<i32>,
    facts_at_eof: String,
}

async fn by_manager(manager: &ProcessManager, spec: ChildSpec) -> Result<Seen, String> {
    let mut child = manager.spawn(spec).await.map_err(|e| format!("{e:?}"))?;
    let pid = child.control.pid();
    drop(child.stdin);
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let read = async {
        tokio::join!(
            child.stdout.read_to_end(&mut out),
            child.stderr.read_to_end(&mut err)
        )
    };
    if tokio::time::timeout(Duration::from_secs(40), read)
        .await
        .is_err()
    {
        let info = child.control.stop(Duration::ZERO).await;
        return Ok(Seen {
            pid,
            out: String::from_utf8_lossy(&out).into_owned(),
            err: format!("TIMEOUT 40 s; {}", String::from_utf8_lossy(&err)),
            code: info.code,
            facts_at_eof: String::new(),
        });
    }
    let facts_at_eof = format!("{:?}", platform::facts(pid));
    let info = child.control.wait().await;
    Ok(Seen {
        pid,
        out: String::from_utf8_lossy(&out).into_owned(),
        err: String::from_utf8_lossy(&err).into_owned(),
        code: info.code,
        facts_at_eof,
    })
}

async fn by_std(program: PathBuf, args: &[&str], dir: &Path) -> Result<Seen, String> {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .envs(std::env::var_os("SystemRoot").map(|root| ("SystemRoot", root)))
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    platform::new_process_group(&mut command);
    let child = command.spawn().map_err(|e| format!("{e:?}"))?;
    let pid = child.id().unwrap_or(0);
    let output = child
        .wait_with_output()
        .await
        .map_err(|e| format!("{e:?}"))?;
    Ok(Seen {
        pid,
        out: String::from_utf8_lossy(&output.stdout).into_owned(),
        err: String::from_utf8_lossy(&output.stderr).into_owned(),
        code: output.status.code(),
        facts_at_eof: String::new(),
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn w480_probe() {
    let Ok(mode) = std::env::var("W480_MODE") else {
        println!("skipped: no W480_MODE");
        return;
    };
    let end = Instant::now() + Duration::from_secs(number("W480_SECONDS", 60));
    let workers = number("W480_WORKERS", 4);
    let killers = number("W480_KILLERS", 0);
    let burn = number("W480_BURN", 0);
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
    let manager = ProcessManager::without_watchdog(store.process_log());
    let stats = Arc::new(Stats::default());
    let stop = Arc::new(AtomicBool::new(false));
    for _ in 0..burn {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            let mut value = 1u64;
            while !stop.load(Ordering::Relaxed) {
                value = std::hint::black_box(value.wrapping_mul(6_364_136_223_846_793_005) + 1);
            }
            value
        });
    }
    let shell = platform::posix_shell().expect("a POSIX shell");
    if mode == "cold" {
        cold(&manager, dir.path(), &shell, end, killers > 0).await;
        stop.store(true, Ordering::Relaxed);
        return;
    }
    let native = std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join("System32").join("cmd.exe"));
    let mut tasks = Vec::new();
    for worker in 0..workers {
        let (mode, manager, stats) = (mode.clone(), Arc::clone(&manager), Arc::clone(&stats));
        let (dir, shell, native) = (dir.path().to_path_buf(), shell.clone(), native.clone());
        tasks.push(tokio::spawn(async move {
            while Instant::now() < end {
                let begin = Instant::now();
                let began = now();
                let sh = ["-c", "echo ready"];
                let seen = match mode.as_str() {
                    "raw-sh" => by_std(shell.clone(), &sh, &dir).await,
                    "manager-native" => {
                        let program = native.clone().expect("SystemRoot");
                        by_manager(&manager, spec(&dir, program, &["/d", "/c", "echo ready"])).await
                    }
                    _ => by_manager(&manager, spec(&dir, shell.clone(), &sh)).await,
                };
                let took = begin.elapsed().as_millis() as u64;
                stats.starts.fetch_add(1, Ordering::Relaxed);
                stats.times.lock().unwrap().push(took);
                if took > 5000 {
                    stats.slow.fetch_add(1, Ordering::Relaxed);
                    println!("W480 SLOW worker {worker} from {began} to {} {took} ms", now());
                }
                match seen {
                    Ok(seen) if seen.out.trim() == "ready" && seen.code == Some(0) => {}
                    Ok(seen) => {
                        stats.bad.fetch_add(1, Ordering::Relaxed);
                        println!(
                            "W480 BAD {mode} worker {worker} pid {} from {began} to {} {took} ms code {:?} ({:#x}) out {:?} err {:?} facts {}",
                            seen.pid, now(), seen.code, seen.code.unwrap_or(0), seen.out, seen.err,
                            seen.facts_at_eof
                        );
                    }
                    Err(error) => {
                        stats.spawn_errors.fetch_add(1, Ordering::Relaxed);
                        println!("W480 SPAWN ERROR {mode} at {} {error}", now());
                    }
                }
            }
        }));
    }
    for killer in 0..killers {
        let (manager, stats) = (Arc::clone(&manager), Arc::clone(&stats));
        let (dir, shell) = (dir.path().to_path_buf(), shell.clone());
        tasks.push(tokio::spawn(async move {
            let mut round = killer * 7;
            while Instant::now() < end {
                round += 1;
                let args = ["-c", "/bin/sleep 5 & echo x; wait"];
                if let Ok(mut child) = manager.spawn(spec(&dir, shell.clone(), &args)).await {
                    tokio::time::sleep(Duration::from_millis(round * 13 % 400)).await;
                    child.control.stop(Duration::ZERO).await;
                    stats.kills.fetch_add(1, Ordering::Relaxed);
                }
            }
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    let mut times = stats.times.lock().unwrap().clone();
    times.sort_unstable();
    let at = |part: usize| times.get(times.len() * part / 1000).copied().unwrap_or(0);
    println!(
        "W480 RESULT {mode} workers {workers} killers {killers} burn {burn}: starts {} bad {} spawn errors {} over 5 s {} kills {}; ms p50 {} p90 {} p99 {} p99.9 {} max {}",
        stats.starts.load(Ordering::Relaxed),
        stats.bad.load(Ordering::Relaxed),
        stats.spawn_errors.load(Ordering::Relaxed),
        stats.slow.load(Ordering::Relaxed),
        stats.kills.load(Ordering::Relaxed),
        at(500),
        at(900),
        at(990),
        at(999),
        times.last().copied().unwrap_or(0)
    );
}

/// Rounds with no other shell: a victim that is stopped `delay` ms after its
/// start, and two shells that start at nearly the same time. Does the stop
/// of one shell in its start change the start of another one?
async fn cold(manager: &Arc<ProcessManager>, dir: &Path, shell: &Path, end: Instant, kill: bool) {
    let (mut rounds, mut bad, mut slow, mut worst) = (0u64, 0u64, 0u64, 0u128);
    let sh = ["-c", "echo ready"];
    while Instant::now() < end {
        rounds += 1;
        let delay = Duration::from_millis(rounds * 7 % 260);
        let gap = Duration::from_millis(rounds * 11 % 60);
        let began = now();
        let victim = async {
            if !kill {
                return;
            }
            if let Ok(mut child) = manager
                .spawn(spec(dir, shell.to_path_buf(), &["-c", "read x"]))
                .await
            {
                tokio::time::sleep(delay).await;
                child.control.stop(Duration::ZERO).await;
            }
        };
        let other = |wait: Duration| async move {
            tokio::time::sleep(wait).await;
            let begin = Instant::now();
            let seen = by_manager(manager, spec(dir, shell.to_path_buf(), &sh)).await;
            (seen, begin.elapsed().as_millis())
        };
        let ((), one, two) = tokio::join!(victim, other(gap), other(gap * 2));
        for (seen, took) in [one, two] {
            worst = worst.max(took);
            if took > 3000 {
                slow += 1;
                println!(
                    "W480 SLOW cold round {rounds} from {began} delay {delay:?} gap {gap:?} {took} ms"
                );
            }
            match seen {
                Ok(seen) if seen.out.trim() == "ready" && seen.code == Some(0) => {}
                Ok(seen) => {
                    bad += 1;
                    println!(
                        "W480 BAD cold worker 0 pid {} round {rounds} from {began} to {} delay {delay:?} gap {gap:?} {took} ms code {:?} ({:#x}) out {:?} err {:?} facts {}",
                        seen.pid,
                        now(),
                        seen.code,
                        seen.code.unwrap_or(0),
                        seen.out,
                        seen.err,
                        seen.facts_at_eof
                    );
                }
                Err(error) => println!("W480 SPAWN ERROR cold {error}"),
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    println!(
        "W480 RESULT cold kill {kill}: rounds {rounds} starts {} bad {bad} over 3 s {slow}; max {worst} ms",
        rounds * 2
    );
}
