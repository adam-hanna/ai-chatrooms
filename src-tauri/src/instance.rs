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
//!   ask. A focus request changes nothing else.
//!
//! The guard is for each data directory, not for the machine: dev runs in
//! two worktrees use two data directories and run at the same time.

use std::fmt;
use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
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

/// The exclusive lock of one data directory. A drop releases it.
pub struct InstanceLock {
    _file: File,
    path: PathBuf,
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
    /// Takes the lock of `data_dir` (it makes the directory if it does not
    /// exist). It does not wait.
    ///
    /// # Errors
    ///
    /// [`InstanceError::AlreadyRunning`] when another open file holds the
    /// lock, also one of this process.
    pub fn acquire(data_dir: &Path) -> Result<Self, InstanceError> {
        std::fs::create_dir_all(data_dir)?;
        let path = data_dir.join(LOCK_FILE);
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file, path }),
            Err(TryLockError::WouldBlock) => Err(InstanceError::AlreadyRunning),
            Err(TryLockError::Error(error)) => Err(InstanceError::Io(error)),
        }
    }

    /// The path of the lock file.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Listens for focus requests of later copies, and calls `on_focus` for each
/// one with the right key. Writes [`FOCUS_FILE`] (mode 0600) with the port
/// and the key. Call it only while this process holds the lock of
/// `data_dir`. The task ends when the process ends.
///
/// # Errors
///
/// Returns an error when the port cannot be bound, the random key cannot be
/// made, or the file cannot be written.
pub async fn serve_focus(
    data_dir: &Path,
    on_focus: impl Fn() + Send + Sync + 'static,
) -> io::Result<JoinHandle<()>> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    let key: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    let path = data_dir.join(FOCUS_FILE);
    let content = format!("{port} {key}\n");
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
    Ok(tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                continue;
            };
            let key = key.clone();
            let on_focus = Arc::clone(&on_focus);
            tokio::spawn(async move {
                if let Ok(Ok(true)) =
                    tokio::time::timeout(FOCUS_LIMIT, answer_focus(stream, &key)).await
                {
                    tracing::info!("a second start of the app asks for the window");
                    on_focus();
                }
            });
        }
    }))
}

/// Reads one request line and answers it. `true` for the right key.
async fn answer_focus(stream: TcpStream, key: &str) -> io::Result<bool> {
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    // A request is one short line: read at most 128 bytes.
    let mut limited = BufReader::new(tokio::io::AsyncReadExt::take(read, 128));
    limited.read_line(&mut line).await?;
    if line.trim_end() != format!("focus {key}") {
        return Ok(false);
    }
    write.write_all(FOCUS_ANSWER.as_bytes()).await?;
    write.write_all(b"\n").await?;
    Ok(true)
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
        assert_eq!(count.load(Ordering::SeqCst), 1);
        // A wrong key changes nothing.
        let content = std::fs::read_to_string(dir.path().join(FOCUS_FILE)).unwrap();
        let port = content.split_whitespace().next().unwrap();
        std::fs::remove_file(dir.path().join(FOCUS_FILE)).unwrap();
        std::fs::write(dir.path().join(FOCUS_FILE), format!("{port} wrong\n")).unwrap();
        assert!(!ask_focus(dir.path()).await);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn a_focus_request_with_no_first_copy_gives_false() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!ask_focus(dir.path()).await);
    }
}
