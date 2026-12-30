//! Case 4 (the token in the throwaway folders) and case 5 (a proxy listener)
//! of spike S1 (issue #560; design `docs/design-agent-identity.md`, section
//! 11.2).

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The largest file that the token search reads.
const SCAN_LIMIT: u64 = 64 * 1024 * 1024;

/// The kind of a file for the results: its first folder below the root and
/// its extension, with no name that can hold an ID or a path of the user.
pub fn kind_of(root: &Path, file: &Path) -> String {
    let relative = file.strip_prefix(root).unwrap_or(file);
    let first = relative
        .components()
        .next()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .unwrap_or_default();
    let depth = relative.components().count();
    let ext = file
        .extension()
        .map(|ext| format!("*.{}", ext.to_string_lossy()))
        .unwrap_or_else(|| "(no extension)".to_owned());
    if depth <= 1 {
        ext
    } else {
        format!("{first}/…/{ext}")
    }
}

/// Each file below `root` that holds one of `tokens`, as its kind
/// ([`kind_of`]), sorted, each kind one time. Links are not followed.
pub fn files_with_token(root: &Path, tokens: &[String]) -> Vec<String> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                walk(&entry.path(), out);
            } else if kind.is_file() {
                out.push(entry.path());
            }
        }
    }
    let mut files = Vec::new();
    walk(root, &mut files);
    let mut found: Vec<String> = files
        .iter()
        .filter(|file| {
            std::fs::metadata(file).is_ok_and(|meta| meta.len() <= SCAN_LIMIT)
                && std::fs::read(file).is_ok_and(|bytes| {
                    tokens.iter().any(|token| {
                        bytes
                            .windows(token.len())
                            .any(|window| window == token.as_bytes())
                    })
                })
        })
        .map(|file| kind_of(root, file))
        .collect();
    found.sort();
    found.dedup();
    found
}

/// What the proxy listener saw.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxySeen {
    /// Each connection to the listener.
    pub connections: usize,
    /// The requests whose target is the bus (its port on a loopback name).
    pub to_bus: usize,
}

/// Tells if the request head names the bus as its target: an absolute URL or
/// a `CONNECT` to the bus port on `127.0.0.1` or `localhost`. Only the
/// answer leaves this function; the head is never stored.
pub fn targets_bus(head: &str, bus_port: u16) -> bool {
    let Some(line) = head.lines().next() else {
        return false;
    };
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        return false;
    };
    let target = target.to_ascii_lowercase();
    let names = [
        format!("127.0.0.1:{bus_port}"),
        format!("localhost:{bus_port}"),
    ];
    if method.eq_ignore_ascii_case("CONNECT") {
        names.contains(&target)
    } else {
        names
            .iter()
            .any(|name| target.starts_with(&format!("http://{name}/")))
    }
}

/// A listener on loopback that acts as an HTTP proxy that refuses each
/// request (`502`). It counts the connections and the requests to the bus.
pub struct ProxyListener {
    pub port: u16,
    seen: Arc<Mutex<ProxySeen>>,
    task: tokio::task::JoinHandle<()>,
}

impl ProxyListener {
    pub async fn start(bus_port: u16) -> Self {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(ProxySeen::default()));
        let task_seen = Arc::clone(&seen);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    continue;
                };
                let seen = Arc::clone(&task_seen);
                tokio::spawn(async move {
                    seen.lock().unwrap().connections += 1;
                    let mut head = Vec::new();
                    let mut buf = [0u8; 2048];
                    while head.len() < 16 * 1024 {
                        let read = tokio::time::timeout(
                            std::time::Duration::from_secs(5),
                            stream.read(&mut buf),
                        )
                        .await;
                        let Ok(Ok(n)) = read else { break };
                        if n == 0 {
                            break;
                        }
                        head.extend_from_slice(&buf[..n]);
                        if head.windows(4).any(|window| window == b"\r\n\r\n") {
                            break;
                        }
                    }
                    if targets_bus(&String::from_utf8_lossy(&head), bus_port) {
                        seen.lock().unwrap().to_bus += 1;
                    }
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                });
            }
        });
        Self { port, seen, task }
    }

    pub fn seen(&self) -> ProxySeen {
        self.seen.lock().unwrap().clone()
    }
}

impl Drop for ProxyListener {
    fn drop(&mut self) {
        self.task.abort();
    }
}
