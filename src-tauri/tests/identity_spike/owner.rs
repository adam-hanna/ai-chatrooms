//! The owner of the client end of a loopback connection (issue #560; design
//! `docs/design-agent-identity.md`, sections 7.3 and 11.2).
//!
//! The spike asks `lsof` (macOS, no admin right) which process holds the TCP
//! socket with the local address of the client and the remote address of the
//! bus. This is test code only: the product lookup of issue #561 uses the
//! system calls in `process/platform/`. The spike uses no `unsafe` and no
//! system call of its own.
//!
//! Only the relation of the owner to the started CLI process (the leader)
//! goes to the results: "leader", "child", "grandchild", "deeper" or
//! "other". No pid goes to the results.

use std::io::Read as _;
use std::net::SocketAddrV4;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ai_chatrooms::process::platform::{self, ProcessIdentity};

/// The `lsof` of macOS.
pub const LSOF: &str = "/usr/sbin/lsof";

/// How many parents the record of an owner keeps.
const CHAIN_DEPTH: usize = 6;

/// One process that holds the client end, with its parents (nearest
/// first). Each parent passes `platform::is_child_of` for the process below
/// it, so a process whose parent ended has a short chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerChain {
    pub identity: ProcessIdentity,
    pub parents: Vec<ProcessIdentity>,
}

/// The result of one lookup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerRecord {
    /// Each process that holds the socket. One for a normal connection, none
    /// when the client closed before the lookup, more than one for an
    /// inherited socket.
    pub holders: Vec<OwnerChain>,
    /// The error of `lsof`, when it failed. "Cannot tell".
    pub error: Option<String>,
    /// The time of the lookup, in milliseconds.
    pub took_ms: u128,
}

/// The relation of an owner to the leader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    Leader,
    Child,
    Grandchild,
    /// Three or more levels below the leader.
    Deeper,
    Other,
}

impl Relation {
    pub fn label(self) -> &'static str {
        match self {
            Self::Leader => "leader",
            Self::Child => "child",
            Self::Grandchild => "grandchild",
            Self::Deeper => "deeper",
            Self::Other => "other",
        }
    }

    /// R1 learns the leader or one direct child (design section 7.2).
    pub fn r1_can_bind(self) -> bool {
        matches!(self, Self::Leader | Self::Child)
    }
}

/// The relation of `chain` to `leader`.
pub fn relation(chain: &OwnerChain, leader: &ProcessIdentity) -> Relation {
    if chain.identity == *leader {
        return Relation::Leader;
    }
    match chain.parents.iter().position(|parent| parent == leader) {
        Some(0) => Relation::Child,
        Some(1) => Relation::Grandchild,
        Some(_) => Relation::Deeper,
        None => Relation::Other,
    }
}

/// The pids in the `lsof -F pn` output that hold a TCP socket with the local
/// address `client` and the remote address `server`. Each other line and each
/// other socket is ignored.
pub fn parse_lsof(text: &str, client: SocketAddrV4, server: SocketAddrV4) -> Vec<u32> {
    let mut pid: Option<u32> = None;
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(kind) = line.chars().next() else {
            continue;
        };
        let rest = &line[kind.len_utf8()..];
        match kind {
            'p' => pid = rest.trim().parse().ok(),
            'n' => {
                let name = rest.split_whitespace().next().unwrap_or("");
                let Some((local, remote)) = name.split_once("->") else {
                    continue;
                };
                let (Ok(local), Ok(remote)) = (
                    local.parse::<SocketAddrV4>(),
                    remote.parse::<SocketAddrV4>(),
                ) else {
                    continue;
                };
                if local == client
                    && remote == server
                    && let Some(pid) = pid
                    && !out.contains(&pid)
                {
                    out.push(pid);
                }
            }
            _ => {}
        }
    }
    out
}

/// The longest run of one `lsof`. At the limit the spike kills it.
pub const LSOF_LIMIT: Duration = Duration::from_secs(6);

/// Runs `lsof` for the TCP sockets of the client port, only of `pids` when
/// given. `Ok(empty)` when no process holds such a socket. `lsof` gets
/// `-S 2` (its own limit for a call of the kernel); when it still runs at
/// [`LSOF_LIMIT`], the spike kills it through its own `Child` handle (its
/// own pid, not yet reaped, so the pid cannot name another process) and
/// gives an error.
pub fn lsof_holders(
    client: SocketAddrV4,
    server: SocketAddrV4,
    pids: Option<&[u32]>,
) -> std::io::Result<Vec<u32>> {
    let mut command = Command::new(LSOF);
    command.args(["-nP", "-w", "-S", "2", "-F", "pn"]);
    if let Some(pids) = pids {
        let list: Vec<String> = pids.iter().map(u32::to_string).collect();
        command.args(["-a", "-p", &list.join(",")]);
    }
    command.arg(format!("-iTCP@{}:{}", client.ip(), client.port()));
    command.env_clear();
    command.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn()?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::other("lsof has no stdout"))?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let deadline = Instant::now() + LSOF_LIMIT;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Err(std::io::Error::other(format!(
                "lsof did not end in {LSOF_LIMIT:?}; the spike killed it"
            )));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let text = reader.join().unwrap_or_default();
    lsof_result(status.code(), &text, client, server)
}

/// The result of one `lsof` from its exit code and its output (run 1 of
/// S1, 30 December 2026). `lsof` exits with 1 when one item of its search
/// list finds nothing: a pid of `-p` that ended between the list and the
/// search gives 1, also when `lsof` printed the row of the socket. So the
/// spike reads the rows first: a row of the client end is the answer, with
/// any exit code. With no such row, exit code 0 or 1 means "no holder", and
/// each other code (or a kill by a signal) is an error.
pub fn lsof_result(
    code: Option<i32>,
    text: &str,
    client: SocketAddrV4,
    server: SocketAddrV4,
) -> std::io::Result<Vec<u32>> {
    let pids = parse_lsof(text, client, server);
    if !pids.is_empty() {
        return Ok(pids);
    }
    match code {
        Some(0 | 1) => Ok(Vec::new()),
        Some(code) => Err(std::io::Error::other(format!(
            "lsof ended with exit code {code}"
        ))),
        None => Err(std::io::Error::other("lsof ended by a signal")),
    }
}

/// The chain of `pid`: its identity and its parents. `None` when the process
/// is gone.
pub fn chain_of(pid: u32) -> Option<OwnerChain> {
    let facts = platform::facts(pid)?;
    let mut parents = Vec::new();
    let mut current = facts;
    while parents.len() < CHAIN_DEPTH {
        let Some(parent) = platform::facts(current.ppid) else {
            break;
        };
        if !platform::is_child_of(&current, &parent.identity()) {
            break;
        }
        parents.push(parent.identity());
        current = parent;
    }
    Some(OwnerChain {
        identity: facts.identity(),
        parents,
    })
}

/// The owner of the client end of one accepted connection. It asks first
/// among `candidates` (the leader and its descendants), which is fast, and
/// then among all processes.
pub fn look_up(client: SocketAddrV4, server: SocketAddrV4, candidates: &[u32]) -> OwnerRecord {
    let begin = Instant::now();
    let mut found = if candidates.is_empty() {
        Ok(Vec::new())
    } else {
        lsof_holders(client, server, Some(candidates))
    };
    if matches!(&found, Ok(pids) if pids.is_empty()) {
        found = lsof_holders(client, server, None);
    }
    match found {
        Ok(pids) => OwnerRecord {
            holders: pids.into_iter().filter_map(chain_of).collect(),
            error: None,
            took_ms: begin.elapsed().as_millis(),
        },
        Err(error) => OwnerRecord {
            holders: Vec::new(),
            error: Some(error.to_string()),
            took_ms: begin.elapsed().as_millis(),
        },
    }
}

/// The pids of `leader` and of each live descendant of it.
pub fn tree_pids(leader: &ProcessIdentity) -> Vec<u32> {
    std::iter::once(leader.pid)
        .chain(platform::descendants(leader).iter().map(|id| id.pid))
        .collect()
}

/// The longest wait for one lookup in the bus.
pub const LOOKUP_WAIT: Duration = Duration::from_secs(15);
