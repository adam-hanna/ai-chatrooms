//! Process facts from the operating system. This file is the one place with
//! platform-specific code. The macOS part is tested. The Linux part exists
//! only so that the workspace builds on Linux; it is not tested.

use std::process::Command;

/// The facts about one live process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    pub pid: i32,
    pub ppid: i32,
    pub pgid: i32,
    /// Session ID (`getsid`). -1 when the system does not give it.
    pub sid: i32,
    /// Start time of the process. On macOS: seconds and microseconds since
    /// the Unix epoch, from `proc_pidinfo`. An `exec` does not change it.
    pub start_sec: u64,
    pub start_usec: u64,
    /// The short name of the executable.
    pub comm: String,
}

/// The facts about `pid`, or `None` when no such live process exists. A
/// zombie is not a live process.
#[cfg(target_os = "macos")]
pub fn info(pid: i32) -> Option<Info> {
    if pid <= 0 {
        return None;
    }
    // SAFETY: `proc_pidinfo` fills a buffer of the size that we give.
    let mut bsd: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            (&raw mut bsd).cast::<libc::c_void>(),
            size,
        )
    };
    const SZOMB: u32 = 5;
    if n != size || bsd.pbi_status == SZOMB {
        return None;
    }
    let name: Vec<u8> = bsd
        .pbi_name
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    let comm: Vec<u8> = bsd
        .pbi_comm
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    let name = if name.is_empty() { comm } else { name };
    Some(Info {
        pid,
        ppid: bsd.pbi_ppid as i32,
        pgid: bsd.pbi_pgid as i32,
        // SAFETY: `getsid` reads only.
        sid: unsafe { libc::getsid(pid) },
        start_sec: bsd.pbi_start_tvsec,
        start_usec: bsd.pbi_start_tvusec,
        comm: String::from_utf8_lossy(&name).into_owned(),
    })
}

#[cfg(target_os = "linux")]
pub fn info(pid: i32) -> Option<Info> {
    // `/proc/<pid>/stat`: "pid (comm) state ppid pgrp session ... starttime".
    // Field 22 is the start time in clock ticks since boot.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let rest: Vec<&str> = stat[close + 1..].split_whitespace().collect();
    if rest.first() == Some(&"Z") {
        return None;
    }
    Some(Info {
        pid,
        ppid: rest.get(1)?.parse().ok()?,
        pgid: rest.get(2)?.parse().ok()?,
        sid: rest.get(3)?.parse().ok()?,
        start_sec: rest.get(19)?.parse().ok()?,
        start_usec: 0,
        comm: stat[open + 1..close].to_string(),
    })
}

/// The IDs of all processes.
#[cfg(target_os = "macos")]
pub fn all_pids() -> Vec<i32> {
    // SAFETY: the first call asks for the count. The second call fills a
    // buffer that is larger than that count.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if count <= 0 {
        return Vec::new();
    }
    let mut buf = vec![0i32; count as usize + 256];
    let bytes = (buf.len() * std::mem::size_of::<i32>()) as libc::c_int;
    let n = unsafe { libc::proc_listallpids(buf.as_mut_ptr().cast::<libc::c_void>(), bytes) };
    buf.truncate(n.max(0) as usize);
    buf.retain(|pid| *pid > 0);
    buf
}

#[cfg(target_os = "linux")]
pub fn all_pids() -> Vec<i32> {
    std::fs::read_dir("/proc")
        .map(|dir| {
            dir.filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// The facts about all live processes that this user can read.
pub fn all() -> Vec<Info> {
    all_pids().into_iter().filter_map(info).collect()
}

/// `pid` and each process below it in the process tree. The walk follows the
/// parent ID. Thus it finds a process only while each process between it and
/// `pid` is alive.
pub fn tree(pid: i32) -> Vec<Info> {
    let all = all();
    let mut found: Vec<Info> = all.iter().filter(|p| p.pid == pid).cloned().collect();
    let mut index = 0;
    while index < found.len() {
        let parent = found[index].pid;
        for p in &all {
            if p.ppid == parent && !found.iter().any(|f| f.pid == p.pid) {
                found.push(p.clone());
            }
        }
        index += 1;
    }
    found
}

/// The environment block of `pid` as the kernel holds it: the strings that
/// the process got at its `exec`. `None` when this user cannot read it.
#[cfg(target_os = "macos")]
fn initial_env(pid: i32) -> Option<Vec<Vec<u8>>> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    // SAFETY: the first call asks for the size. The second call fills a
    // buffer of that size.
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || size < 4 {
        return None;
    }
    let mut buf = vec![0u8; size];
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buf.as_mut_ptr().cast::<libc::c_void>(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || size < 4 {
        return None;
    }
    buf.truncate(size);
    // Layout: argc (4 bytes), the path of the executable, NUL bytes, argc
    // argument strings, then the environment strings.
    let argc = i32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]).max(0) as usize;
    let mut pos = 4;
    while pos < buf.len() && buf[pos] != 0 {
        pos += 1;
    }
    while pos < buf.len() && buf[pos] == 0 {
        pos += 1;
    }
    let mut strings = buf[pos..].split(|b| *b == 0);
    for _ in 0..argc {
        strings.next()?;
    }
    Some(
        strings
            .take_while(|s| !s.is_empty())
            .map(<[u8]>::to_vec)
            .collect(),
    )
}

#[cfg(target_os = "linux")]
fn initial_env(pid: i32) -> Option<Vec<Vec<u8>>> {
    let raw = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    Some(
        raw.split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .map(<[u8]>::to_vec)
            .collect(),
    )
}

/// True when the environment of `pid` holds exactly `name=value`. The
/// function compares only this one string. It never returns or logs the
/// environment.
pub fn env_has(pid: i32, name: &str, value: &str) -> bool {
    let wanted = format!("{name}={value}").into_bytes();
    initial_env(pid).is_some_and(|env| env.contains(&wanted))
}

/// All live processes whose environment holds `name=value`.
pub fn with_env(name: &str, value: &str) -> Vec<Info> {
    all()
        .into_iter()
        .filter(|p| env_has(p.pid, name, value))
        .collect()
}

/// The start time as `ps -o lstart=` prints it, for example
/// `Thu Dec  3 10:15:02 2026`. The resolution is one second. vibe-code uses
/// this value for its identity check.
pub fn lstart(pid: i32) -> Option<String> {
    let out = Command::new("ps")
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// The command line as `ps -o command=` prints it. For evidence only.
pub fn command(pid: i32) -> String {
    Command::new("ps")
        .args(["-o", "command=", "-p", &pid.to_string()])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}
