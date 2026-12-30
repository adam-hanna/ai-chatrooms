//! The single-instance guard: one copy of the app for each data directory
//! (issue #78; `docs/design.md`, section 4.4).
//!
//! Two copies of the app on one data directory would each run the recovery
//! on the live database, each start agents, each write the hub tables, and
//! empty the scratch root of the other. Thus:
//!
//! - **The lock.** The core holds an exclusive lock on the file
//!   [`LOCK_FILE`] in the data directory, from before the store opens until
//!   it stops. It is an advisory lock of the OS on an open file
//!   (`File::try_lock`: `flock` on Unix), so it ends with the process, also
//!   after a crash or `kill -9`: a stale lock is not possible, and no PID is
//!   read. The file itself stays: a delete of a held lock file would let a
//!   second copy lock a new file of the same name.
//! - **The focus request.** The first copy listens on a loopback port and
//!   writes the port and a random key to [`FOCUS_FILE`]. A second start that
//!   finds the lock held sends the key to that port; the first copy brings
//!   its window to the front, and the second copy exits. The key comes from
//!   the data directory, so only a process that can read that directory can
//!   ask. A focus request changes nothing else. The core keeps the
//!   [`FocusServer`]; at the start of `Core::shutdown` it stops the listener
//!   and removes the file. A second start that gets no answer (the first
//!   copy stops, or does not answer) shows a status and does not open the
//!   store.
//!
//! The guard is for each data directory, not for the machine: dev runs in
//! two worktrees use two data directories and run at the same time.

use std::fmt;
use std::fs::{File, TryLockError};
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

use crate::process::platform;

/// The lock file in the data directory.
pub const LOCK_FILE: &str = "aichatrooms.lock";

/// The file in the data directory with the port and the key of the focus
/// request of the copy that holds the lock.
pub const FOCUS_FILE: &str = "aichatrooms.focus";

/// The limit of one focus request: connect, send, and read the answer.
pub const FOCUS_LIMIT: Duration = Duration::from_secs(2);

/// The answer of the first copy to a focus request with the right key.
const FOCUS_ANSWER: &str = "ok";

/// The most focus connections open at one time. A focus request is rare;
/// any local process can connect without the key, so a new connection over
/// the cap closes at once, and a flood holds at most this many descriptors.
pub const FOCUS_CONNECTIONS: usize = 4;

/// The most bytes of one request line.
pub const FOCUS_REQUEST_BYTES: u64 = 128;

/// The pause after a failed `accept` (for example `EMFILE`), as the bus does.
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);

/// The exclusive lock of one data directory. A drop releases it.
pub struct InstanceLock {
    file: File,
    path: PathBuf,
}

impl Drop for InstanceLock {
    /// Unlocks before the close. A child process that another thread forks
    /// at this time shares the open file until its `exec`; a close alone
    /// would leave the lock held until then.
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

impl fmt::Debug for InstanceLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstanceLock")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// Why the lock was not taken.
#[derive(Debug, thiserror::Error)]
pub enum InstanceError {
    /// Another process holds the lock: another copy of the app uses the data
    /// directory.
    #[error("another copy of the app uses this data directory")]
    AlreadyRunning,
    /// The lock file cannot be made or locked.
    #[error("cannot lock the data directory: {0}")]
    Io(#[from] io::Error),
}

impl InstanceLock {
    /// Takes the lock of `data_dir` (it makes the directory with mode 0700 if
    /// it does not exist). It does not wait. A symbolic link in place of the
    /// lock file is refused.
    ///
    /// # Errors
    ///
    /// [`InstanceError::AlreadyRunning`] when another open file holds the
    /// lock, also one of this process.
    pub fn acquire(data_dir: &Path) -> Result<Self, InstanceError> {
        // Mode 0700 for a new directory: it holds the database and the
        // focus key (issue #167).
        platform::create_private_dir_all(data_dir)?;
        let path = data_dir.join(LOCK_FILE);
        // Mode 0600: `flock` works on a read-only descriptor, so a process
        // that can read the file could hold the lock.
        let file = platform::open_private_lock_file(&path)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { file, path }),
            Err(TryLockError::WouldBlock) => Err(InstanceError::AlreadyRunning),
            Err(TryLockError::Error(error)) => Err(InstanceError::Io(error)),
        }
    }

    /// The path of the lock file.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// The focus server of the first copy. It runs until [`FocusServer::stop`]
/// or the end of the process; a drop does not stop it. The core keeps it,
/// and `Core::shutdown` calls [`FocusServer::close`] first: a copy that
/// stops does not answer a focus request (issue #167).
#[derive(Debug)]
pub struct FocusServer {
    addr: SocketAddr,
    file: PathBuf,
    task: JoinHandle<()>,
}

impl FocusServer {
    /// The address of the listener: always on loopback.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// The path of the focus file that this server wrote.
    pub fn file(&self) -> &Path {
        &self.file
    }

    /// Stops the listener. The focus file stays.
    pub fn stop(&self) {
        self.task.abort();
    }

    /// Stops the listener and removes the focus file. Call it only while
    /// this process holds the lock of the data directory: after the release,
    /// the file can belong to the next copy.
    pub fn close(&self) {
        self.stop();
        match std::fs::remove_file(&self.file) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => tracing::warn!(%error, "cannot remove the focus file"),
        }
    }
}

/// Listens for focus requests of later copies, and calls `on_focus` for each
/// one with the right key. Writes [`FOCUS_FILE`] (mode 0600) with the port
/// and the key. Call it only while this process holds the lock of
/// `data_dir`. At most [`FOCUS_CONNECTIONS`] connections are open.
///
/// # Errors
///
/// Returns an error when the port cannot be bound, the random key cannot be
/// made, or the file cannot be written.
pub async fn serve_focus(
    data_dir: &Path,
    on_focus: impl Fn() + Send + Sync + 'static,
) -> io::Result<FocusServer> {
    // Loopback only. Never `0.0.0.0`.
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    let key: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    let file = data_dir.join(FOCUS_FILE);
    let path = file.clone();
    let content = format!("{} {key}\n", addr.port());
    tokio::task::spawn_blocking(move || {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        platform::write_private_file(&path, content.as_bytes())
    })
    .await
    .map_err(io::Error::other)??;
    let on_focus = Arc::new(on_focus);
    let expected: [u8; 32] = Sha256::digest(format!("focus {key}").as_bytes()).into();
    let permits = Arc::new(Semaphore::new(FOCUS_CONNECTIONS));
    let task = tokio::spawn(async move {
        loop {
            let stream = match listener.accept().await {
                Ok((stream, _)) => stream,
                Err(error) => {
                    tracing::warn!(%error, "the focus listener cannot accept a connection");
                    tokio::time::sleep(ACCEPT_PAUSE).await;
                    continue;
                }
            };
            // Over the cap: the drop closes the connection at once.
            let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
                tracing::debug!("too many focus connections: one is closed");
                continue;
            };
            let on_focus = Arc::clone(&on_focus);
            tokio::spawn(async move {
                let _permit = permit;
                if let Ok(Ok(true)) =
                    tokio::time::timeout(FOCUS_LIMIT, answer_focus(stream, &expected)).await
                {
                    tracing::info!("a second start of the app asks for the window");
                    on_focus();
                }
            });
        }
    });
    Ok(FocusServer { addr, file, task })
}

/// Reads one request line and answers it. `true` for the right key.
/// `expected` is the SHA-256 hash of the right line.
async fn answer_focus(stream: TcpStream, expected: &[u8; 32]) -> io::Result<bool> {
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    // A request is one short line.
    let mut limited = BufReader::new(tokio::io::AsyncReadExt::take(read, FOCUS_REQUEST_BYTES));
    limited.read_line(&mut line).await?;
    let got: [u8; 32] = Sha256::digest(line.trim_end().as_bytes()).into();
    if !hashes_equal(&got, expected) {
        return Ok(false);
    }
    write.write_all(FOCUS_ANSWER.as_bytes()).await?;
    write.write_all(b"\n").await?;
    Ok(true)
}

/// Compares two hashes in a time that does not depend on their content, as
/// the bus does for its tokens.
fn hashes_equal(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let difference = a
        .iter()
        .zip(b.iter())
        .fold(0_u8, |difference, (x, y)| difference | (x ^ y));
    std::hint::black_box(difference) == 0
}

/// The start decision of the app for one data directory.
#[derive(Debug)]
pub enum Claim {
    /// This is the first copy: it holds the lock, and it answers the focus
    /// requests of later copies (`None` when the focus server did not
    /// start).
    First {
        lock: InstanceLock,
        focus: Option<FocusServer>,
    },
    /// Another copy holds the lock. This copy asked it for the focus.
    /// `focused` is `true` when the other copy answered: then this copy
    /// exits. When it is `false`, this copy shows a failed status and opens
    /// nothing.
    Second { focused: bool },
}

/// Takes the lock of `data_dir` and starts the focus server with
/// `on_focus`, or, when another copy holds the lock, asks that copy for the
/// focus. `state::start` calls it before anything else.
///
/// # Errors
///
/// [`InstanceError::Io`] when the lock file cannot be made or locked.
pub async fn claim(
    data_dir: &Path,
    on_focus: impl Fn() + Send + Sync + 'static,
) -> Result<Claim, InstanceError> {
    claim_with_wait(data_dir, on_focus, Duration::ZERO).await
}

/// The pause between two tries of the lock in [`claim_with_wait`].
const LOCK_RETRY: Duration = Duration::from_millis(200);

/// [`claim`], but when another copy holds the lock it tries again for up to
/// `wait`, with no focus request in that time. The updater
/// (`docs/design-updater.md`, section 7.3): the new version can start while
/// the old one still ends (on Windows the installer starts it). Only after
/// `wait` does this copy ask for the focus.
///
/// # Errors
///
/// [`InstanceError::Io`] when the lock file cannot be made or locked.
pub async fn claim_with_wait(
    data_dir: &Path,
    on_focus: impl Fn() + Send + Sync + 'static,
    wait: Duration,
) -> Result<Claim, InstanceError> {
    let deadline = tokio::time::Instant::now() + wait;
    let mut acquired = InstanceLock::acquire(data_dir);
    if matches!(acquired, Err(InstanceError::AlreadyRunning)) && !wait.is_zero() {
        tracing::info!("the data directory is still locked after an update: wait for the old copy");
    }
    while matches!(acquired, Err(InstanceError::AlreadyRunning))
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(LOCK_RETRY).await;
        acquired = InstanceLock::acquire(data_dir);
    }
    match acquired {
        Ok(lock) => {
            let focus = match serve_focus(data_dir, on_focus).await {
                Ok(server) => Some(server),
                Err(error) => {
                    tracing::warn!(
                        %error,
                        "no focus requests: a second start cannot bring this window to the front"
                    );
                    None
                }
            };
            Ok(Claim::First { lock, focus })
        }
        Err(InstanceError::AlreadyRunning) => {
            tracing::info!("another copy of the app uses this data directory; it gets the focus");
            let focused = ask_focus(data_dir).await;
            if !focused {
                tracing::info!("the other copy did not answer; this copy shows a failed status");
            }
            Ok(Claim::Second { focused })
        }
        Err(error) => Err(error),
    }
}

/// Asks the copy that holds the lock of `data_dir` to bring its window to
/// the front. `true` when it answered. A copy that still starts, or that has
/// no window, gives `false`.
pub async fn ask_focus(data_dir: &Path) -> bool {
    match tokio::time::timeout(FOCUS_LIMIT, send_focus(data_dir)).await {
        Ok(Ok(answered)) => answered,
        Ok(Err(error)) => {
            tracing::info!(%error, "the first copy of the app did not take the focus request");
            false
        }
        Err(_) => {
            tracing::info!("the first copy of the app did not answer the focus request");
            false
        }
    }
}

async fn send_focus(data_dir: &Path) -> io::Result<bool> {
    let content = tokio::fs::read_to_string(data_dir.join(FOCUS_FILE)).await?;
    let mut parts = content.split_whitespace();
    let (Some(port), Some(key)) = (parts.next(), parts.next()) else {
        return Ok(false);
    };
    let port: u16 = port
        .parse()
        .map_err(|_| io::Error::other("the focus file has no port"))?;
    let stream = TcpStream::connect(("127.0.0.1", port)).await?;
    let (read, mut write) = stream.into_split();
    write.write_all(format!("focus {key}\n").as_bytes()).await?;
    let mut answer = String::new();
    BufReader::new(tokio::io::AsyncReadExt::take(read, 16))
        .read_line(&mut answer)
        .await?;
    Ok(answer.trim_end() == FOCUS_ANSWER)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn a_second_lock_of_one_directory_is_refused_and_a_drop_releases_it() {
        let dir = tempfile::tempdir().unwrap();
        let first = InstanceLock::acquire(dir.path()).unwrap();
        assert!(matches!(
            InstanceLock::acquire(dir.path()),
            Err(InstanceError::AlreadyRunning)
        ));
        // Another directory has its own lock.
        let other = tempfile::tempdir().unwrap();
        let _other = InstanceLock::acquire(other.path()).unwrap();
        drop(first);
        let again = InstanceLock::acquire(dir.path()).unwrap();
        assert!(again.path().is_file());
    }

    /// The updater (section 7.3): a start after an update waits for the
    /// lock of the old copy, and gets it when the old copy ends in time.
    #[tokio::test]
    async fn a_claim_with_a_wait_gets_the_lock_when_the_old_copy_ends() {
        let dir = tempfile::tempdir().unwrap();
        let old = InstanceLock::acquire(dir.path()).unwrap();
        let release = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            drop(old);
        });
        let claim = claim_with_wait(dir.path(), || {}, Duration::from_secs(10))
            .await
            .unwrap();
        assert!(matches!(claim, Claim::First { .. }));
        release.await.unwrap();
    }

    /// With no end of the old copy, the wait ends and the copy asks for the
    /// focus (no focus server here, so no answer).
    #[tokio::test]
    async fn a_claim_with_a_wait_gives_second_after_the_wait() {
        let dir = tempfile::tempdir().unwrap();
        let _old = InstanceLock::acquire(dir.path()).unwrap();
        let start = std::time::Instant::now();
        let claim = claim_with_wait(dir.path(), || {}, Duration::from_millis(600))
            .await
            .unwrap();
        assert!(matches!(claim, Claim::Second { focused: false }));
        assert!(start.elapsed() >= Duration::from_millis(600));
    }

    #[test]
    fn the_lock_makes_a_missing_data_directory() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a").join("b");
        let _lock = InstanceLock::acquire(&nested).unwrap();
        assert!(nested.join(LOCK_FILE).is_file());
    }

    #[tokio::test]
    async fn a_focus_request_with_the_key_reaches_the_first_copy() {
        let dir = tempfile::tempdir().unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&count);
        let task = serve_focus(dir.path(), move || {
            seen.fetch_add(1, Ordering::SeqCst);
        })
        .await
        .unwrap();
        assert!(ask_focus(dir.path()).await);
        assert_eq!(wait_for_count(&count, 1).await, 1);
        // A wrong key changes nothing.
        let content = std::fs::read_to_string(dir.path().join(FOCUS_FILE)).unwrap();
        let port = content.split_whitespace().next().unwrap();
        std::fs::remove_file(dir.path().join(FOCUS_FILE)).unwrap();
        std::fs::write(dir.path().join(FOCUS_FILE), format!("{port} wrong\n")).unwrap();
        assert!(!ask_focus(dir.path()).await);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        task.stop();
    }

    /// A focus server that counts its focus requests.
    async fn counting_server(dir: &Path) -> (FocusServer, Arc<AtomicUsize>) {
        let count = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&count);
        let server = serve_focus(dir, move || {
            seen.fetch_add(1, Ordering::SeqCst);
        })
        .await
        .unwrap();
        (server, count)
    }

    /// Waits until `count` is `want`, for at most `FOCUS_LIMIT`, and gives
    /// the last value. The server writes its answer before it calls
    /// `on_focus`, so the answer can reach the client before the count
    /// changes (issue #179).
    async fn wait_for_count(count: &AtomicUsize, want: usize) -> usize {
        let deadline = tokio::time::Instant::now() + FOCUS_LIMIT;
        loop {
            let value = count.load(Ordering::SeqCst);
            if value == want || tokio::time::Instant::now() >= deadline {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// `true` when the server closes `stream` within `limit`.
    async fn closes_within(stream: &mut TcpStream, limit: Duration) -> bool {
        use tokio::io::AsyncReadExt;
        let mut byte = [0u8; 1];
        matches!(
            tokio::time::timeout(limit, stream.read(&mut byte)).await,
            Ok(Ok(0) | Err(_))
        )
    }

    /// Review round 1 of PR #159, P2-2: the start decision with no GUI.
    #[tokio::test]
    async fn the_first_claim_serves_the_focus_and_the_second_asks_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&count);
        let first = claim(dir.path(), move || {
            seen.fetch_add(1, Ordering::SeqCst);
        })
        .await
        .unwrap();
        let Claim::First { lock, focus } = first else {
            panic!("the first claim is not First: {first:?}");
        };
        let focus = focus.unwrap();
        let second = claim(dir.path(), || {}).await.unwrap();
        assert!(
            matches!(second, Claim::Second { focused: true }),
            "{second:?}"
        );
        assert_eq!(wait_for_count(&count, 1).await, 1);
        // The lock is held until its drop.
        assert!(matches!(
            InstanceLock::acquire(dir.path()),
            Err(InstanceError::AlreadyRunning)
        ));
        focus.stop();
        drop(lock);
        let third = claim(dir.path(), || {}).await.unwrap();
        assert!(matches!(third, Claim::First { .. }), "{third:?}");
        if let Claim::First {
            focus: Some(focus), ..
        } = third
        {
            focus.stop();
        }
    }

    /// Review round 1 of PR #159, P2-3: the listener is on loopback.
    #[tokio::test]
    async fn the_focus_listener_is_on_loopback() {
        let dir = tempfile::tempdir().unwrap();
        let (server, _) = counting_server(dir.path()).await;
        assert!(
            server.local_addr().ip().is_loopback(),
            "{}",
            server.local_addr()
        );
        server.stop();
    }

    /// Review round 1 of PR #159, P1: at the cap, a new connection closes at
    /// once; after the flood, a request with the key works.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_flood_of_connections_is_capped_and_the_focus_works_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let (server, count) = counting_server(dir.path()).await;
        let addr = server.local_addr();
        let mut held = Vec::new();
        for _ in 0..FOCUS_CONNECTIONS {
            held.push(TcpStream::connect(addr).await.unwrap());
        }
        // Each connection over the cap closes long before `FOCUS_LIMIT`.
        for _ in 0..3 * FOCUS_CONNECTIONS {
            let mut extra = TcpStream::connect(addr).await.unwrap();
            assert!(
                closes_within(&mut extra, FOCUS_LIMIT / 4).await,
                "a connection over the cap stays open"
            );
        }
        drop(held);
        // The permits come back when the server sees the closed streams.
        let deadline = tokio::time::Instant::now() + 2 * FOCUS_LIMIT;
        while !ask_focus(dir.path()).await {
            assert!(
                tokio::time::Instant::now() < deadline,
                "no focus after the flood"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(wait_for_count(&count, 1).await, 1);
        server.stop();
    }

    /// Review round 1 of PR #159, P2-3: a long line with no newline closes
    /// after `FOCUS_REQUEST_BYTES`, not at the time limit.
    #[tokio::test]
    async fn a_long_request_line_closes_the_connection_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let (server, count) = counting_server(dir.path()).await;
        let mut stream = TcpStream::connect(server.local_addr()).await.unwrap();
        stream.write_all(&[b'a'; 4096]).await.unwrap();
        assert!(closes_within(&mut stream, FOCUS_LIMIT / 4).await);
        assert_eq!(count.load(Ordering::SeqCst), 0);
        server.stop();
    }

    /// Review round 1 of PR #159, P2-3: a silent connection closes at
    /// `FOCUS_LIMIT`.
    #[tokio::test]
    async fn a_silent_connection_closes_at_the_time_limit() {
        let dir = tempfile::tempdir().unwrap();
        let (server, _) = counting_server(dir.path()).await;
        let mut stream = TcpStream::connect(server.local_addr()).await.unwrap();
        let started = tokio::time::Instant::now();
        assert!(closes_within(&mut stream, FOCUS_LIMIT + Duration::from_secs(3)).await);
        assert!(started.elapsed() >= FOCUS_LIMIT - Duration::from_millis(100));
        server.stop();
    }

    #[test]
    fn hashes_equal_compares_each_byte() {
        let a = [7u8; 32];
        let mut b = a;
        assert!(hashes_equal(&a, &b));
        for index in [0, 15, 31] {
            b = a;
            b[index] ^= 1;
            assert!(!hashes_equal(&a, &b));
        }
    }

    #[tokio::test]
    async fn a_focus_request_with_no_first_copy_gives_false() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!ask_focus(dir.path()).await);
    }
}
