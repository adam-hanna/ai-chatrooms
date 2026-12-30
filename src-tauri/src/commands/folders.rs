//! The folder browser of the wizard on the phone (`docs/design-phone.md`,
//! section 15).
//!
//! The rules (each one has a test in `tests/folders.rs`):
//!
//! - The roots are the home folder and the folder of each room. A path
//!   outside of them is `invalid`. The core resolves the real path first, so
//!   a link does not lead out of a root.
//! - A page holds folders only: no file, no hidden name (a name that starts
//!   with a dot), no size and no content. A link to a folder shows only when
//!   its real path is inside a root.
//! - At most [`MAX_FOLDERS`] folders, sorted by name; `more` tells that the
//!   folder has more.
//! - Each read runs in a blocking task with a limit of [`READ_LIMIT`], and at
//!   most [`MAX_READS`] of them run at the same time. A read that does not
//!   end keeps its place until it ends, so a folder that hangs cannot start
//!   more blocking threads. The wait for a place counts in the limit.
//!
//! The command only reads the file system. It writes nothing and starts no
//! program. The limits protect the user from a long or a confusing list; they
//! are not a security boundary (design section 15). No log line holds a path:
//! a path can name the account.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::State;
use tokio::sync::Semaphore;

use super::support::{ready, store_error};
use crate::error::{CommandError, ErrorKind};
use crate::process::platform;
use crate::state::{Core, CoreState};

/// The most folders on one page.
pub const MAX_FOLDERS: usize = 500;

/// The time limit of one call: the wait for a place and the read.
pub const READ_LIMIT: Duration = Duration::from_secs(5);

/// The most reads that run at the same time.
pub const MAX_READS: usize = 2;

/// The name of the root that is the home folder.
pub const HOME_NAME: &str = "Home";

/// The message of a path outside of each root.
pub const OUTSIDE_ROOTS: &str =
    "the folder is not inside your home folder or the folder of a room; choose another folder";

/// The message of a read that did not end in the time limit.
pub const READ_TIMED_OUT: &str = "the folder did not answer in 5 s. A network folder can be slow, \
     or the computer asks for permission. Answer there, or choose another folder.";

/// The message when the places for a read stay taken for the whole limit.
pub const READS_BUSY: &str =
    "the computer still reads other folders that do not answer; try again later";

/// The message of a folder that the app cannot read (for example the
/// question of macOS about Documents, Desktop or Downloads).
pub const NO_PERMISSION: &str = "the app cannot read this folder. If the computer asks for \
     permission, answer there, or choose another folder.";

/// The folder to list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct FolderQuery {
    /// `None`: the list of the roots.
    pub path: Option<String>,
}

/// One page of the folder browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct FolderPage {
    /// The real path of the folder of the page. `None`: the list of the
    /// roots.
    pub path: Option<String>,
    /// The folder above, when it is inside a root. `None` on a root and on
    /// the list of the roots: the step up then goes to the list of the roots.
    pub parent: Option<String>,
    pub folders: Vec<FolderItem>,
    /// The folder has more than 500 folders; the page has the first 500.
    pub more: bool,
}

/// One folder of a [`FolderPage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct FolderItem {
    pub name: String,
    /// The real path: for a link, the path of its target.
    pub path: String,
    pub is_git_repo: bool,
}

/// A hook that runs at the start of each read, in the blocking task, with
/// the path of the query. Tests use it to make a read that hangs.
#[cfg(any(test, feature = "test-support"))]
pub type ReadHook = Arc<dyn Fn(Option<&str>) + Send + Sync>;

/// The limits of the reads: the time limit and the places. The command uses
/// one browser for the whole app ([`FolderBrowser::shared`]).
#[derive(Clone)]
pub struct FolderBrowser {
    limit: Duration,
    places: Arc<Semaphore>,
    #[cfg(any(test, feature = "test-support"))]
    hook: Option<ReadHook>,
}

impl FolderBrowser {
    /// A browser with its own places and this time limit.
    pub fn new(limit: Duration) -> Self {
        Self {
            limit,
            places: Arc::new(Semaphore::new(MAX_READS)),
            #[cfg(any(test, feature = "test-support"))]
            hook: None,
        }
    }

    /// The browser of the app: [`READ_LIMIT`] and [`MAX_READS`] places.
    pub fn shared() -> &'static Self {
        static SHARED: OnceLock<FolderBrowser> = OnceLock::new();
        SHARED.get_or_init(|| Self::new(READ_LIMIT))
    }

    /// This browser with a hook at the start of each read (tests).
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_hook(mut self, hook: ReadHook) -> Self {
        self.hook = Some(hook);
        self
    }

    /// The count of free places (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn free_places(&self) -> usize {
        self.places.available_permits()
    }
}

/// The folders of one folder, or the roots.
///
/// # Errors
///
/// Returns a [`CommandError`]: `invalid` for a path that is not absolute,
/// that is outside of each root or that is not a folder; `not_found` for a
/// folder that does not exist; `io` for a folder that the app cannot read;
/// `unavailable` for a read over the time limit.
#[tauri::command]
pub async fn list_folders(
    core: State<'_, CoreState>,
    query: FolderQuery,
) -> Result<FolderPage, CommandError> {
    list_folders_with(&*ready(&core, "list_folders").await?, query).await
}

/// The body of [`list_folders`]. Remote access calls it for a phone.
///
/// # Errors
///
/// Returns a [`CommandError`], as [`list_folders`].
pub async fn list_folders_with(
    core: &Core,
    query: FolderQuery,
) -> Result<FolderPage, CommandError> {
    list_folders_in(core, FolderBrowser::shared(), query).await
}

/// [`list_folders_with`] with the limits of `browser`. Tests give a short
/// limit and a hook.
///
/// # Errors
///
/// Returns a [`CommandError`], as [`list_folders`].
pub async fn list_folders_in(
    core: &Core,
    browser: &FolderBrowser,
    query: FolderQuery,
) -> Result<FolderPage, CommandError> {
    const COMMAND: &str = "list_folders";
    // The path can name the account: log only that the command ran.
    tracing::debug!(command = COMMAND, roots = query.path.is_none(), "command");
    if let Some(path) = &query.path
        && !Path::new(path).is_absolute()
    {
        return Err(CommandError::new(
            ErrorKind::Invalid,
            "the folder path is not an absolute path",
        ));
    }
    let mut roots = Vec::new();
    if let Some(home) = core.providers().env().home() {
        roots.push(PathBuf::from(home));
    }
    let rooms = core
        .store()
        .rooms()
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    roots.extend(
        rooms
            .into_iter()
            .filter_map(|room| room.repo_path)
            .map(PathBuf::from),
    );

    let deadline = tokio::time::Instant::now() + browser.limit;
    let Ok(Ok(place)) =
        tokio::time::timeout_at(deadline, Arc::clone(&browser.places).acquire_owned()).await
    else {
        tracing::warn!(command = COMMAND, "the places for a folder read stay taken");
        return Err(CommandError::new(ErrorKind::Unavailable, READS_BUSY));
    };
    #[cfg(any(test, feature = "test-support"))]
    let hook = browser.hook.clone();
    let read = tokio::task::spawn_blocking(move || {
        // The place stays taken until the read ends, also after the time
        // limit: a folder that hangs keeps its thread.
        let _place = place;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(hook) = hook {
            hook(query.path.as_deref());
        }
        read_page(&roots, query.path.as_deref())
    });
    match tokio::time::timeout_at(deadline, read).await {
        Ok(Ok(Ok(page))) => Ok(page),
        Ok(Ok(Err(error))) => {
            tracing::debug!(command = COMMAND, kind = ?error.kind, "the command failed");
            Err(error)
        }
        Ok(Err(error)) => {
            tracing::warn!(command = COMMAND, %error, "the folder read failed");
            Err(CommandError::new(
                ErrorKind::Internal,
                "the folder read failed; the log has the details",
            ))
        }
        Err(_) => {
            tracing::warn!(
                command = COMMAND,
                "a folder read did not end in the time limit"
            );
            Err(CommandError::new(ErrorKind::Unavailable, READ_TIMED_OUT))
        }
    }
}

/// The page of `path`, or of the roots. Runs in a blocking task.
fn read_page(candidates: &[PathBuf], path: Option<&str>) -> Result<FolderPage, CommandError> {
    let roots = real_roots(candidates);
    let Some(path) = path else {
        let folders = roots
            .iter()
            .enumerate()
            .filter_map(|(index, root)| {
                let name = if index == 0 && is_home(candidates, root) {
                    HOME_NAME.to_owned()
                } else {
                    root.file_name()?.to_str()?.to_owned()
                };
                Some(FolderItem {
                    name,
                    path: root.to_str()?.to_owned(),
                    is_git_repo: is_git_repo(root),
                })
            })
            .collect();
        return Ok(FolderPage {
            path: None,
            parent: None,
            folders,
            more: false,
        });
    };
    let real = platform::canonicalize(path).map_err(|error| {
        // A path outside of each root gets the same answer, also when it
        // does not exist. The compare takes each root as the room has it and
        // as its real path.
        if inside(Path::new(path), &roots) || inside(Path::new(path), candidates) {
            read_error(&error)
        } else {
            CommandError::new(ErrorKind::Invalid, OUTSIDE_ROOTS)
        }
    })?;
    if !inside(&real, &roots) {
        return Err(CommandError::new(ErrorKind::Invalid, OUTSIDE_ROOTS));
    }
    if !real.is_dir() {
        return Err(CommandError::new(
            ErrorKind::Invalid,
            "the path is not a folder",
        ));
    }
    let Some(text) = real.to_str() else {
        return Err(CommandError::new(
            ErrorKind::Invalid,
            "the folder path is not text",
        ));
    };
    let parent = real
        .parent()
        .filter(|parent| inside(parent, &roots))
        .and_then(Path::to_str)
        .map(str::to_owned);
    let (folders, more) = read_folders(&real, &roots)?;
    Ok(FolderPage {
        path: Some(text.to_owned()),
        parent,
        folders,
        more,
    })
}

/// The real path of each root that exists, with no double. The home folder
/// comes first, then the folders of the rooms in the order of creation.
fn real_roots(candidates: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for candidate in candidates {
        if !candidate.is_absolute() {
            continue;
        }
        if let Ok(real) = platform::canonicalize(candidate)
            && real.is_dir()
            && !roots.contains(&real)
        {
            roots.push(real);
        }
    }
    roots
}

/// Tells if `root` is the real path of the home folder (the first candidate).
fn is_home(candidates: &[PathBuf], root: &Path) -> bool {
    candidates
        .first()
        .and_then(|home| platform::canonicalize(home).ok())
        .is_some_and(|home| home == root)
}

/// Tells if `path` is a root or inside one. The compare is by components.
fn inside(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| path.starts_with(root))
}

/// Tells if the folder is the top of a git repository or of a worktree: it
/// holds `.git` (a folder, or a file in a worktree).
fn is_git_repo(folder: &Path) -> bool {
    folder.join(".git").symlink_metadata().is_ok()
}

/// The folders of `real`, sorted by name, at most [`MAX_FOLDERS`], and if it
/// has more.
fn read_folders(real: &Path, roots: &[PathBuf]) -> Result<(Vec<FolderItem>, bool), CommandError> {
    let mut candidates: Vec<(String, bool)> = Vec::new();
    for entry in std::fs::read_dir(real).map_err(|error| read_error(&error))? {
        let Ok(entry) = entry else { continue };
        // A name that is not text cannot be a path of the protocol.
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            candidates.push((name, false));
        } else if kind.is_symlink() {
            candidates.push((name, true));
        }
    }
    candidates.sort_by(|(left, _), (right, _)| {
        left.to_lowercase()
            .cmp(&right.to_lowercase())
            .then_with(|| left.cmp(right))
    });
    let mut folders = Vec::new();
    for (name, link) in candidates {
        let path = real.join(&name);
        let path = if link {
            // Only a link to a folder inside a root shows, at its real path.
            match platform::canonicalize(&path) {
                Ok(target) if target.is_dir() && inside(&target, roots) => target,
                _ => continue,
            }
        } else {
            path
        };
        let Some(text) = path.to_str() else { continue };
        if folders.len() == MAX_FOLDERS {
            return Ok((folders, true));
        }
        folders.push(FolderItem {
            name,
            path: text.to_owned(),
            is_git_repo: is_git_repo(&path),
        });
    }
    Ok((folders, false))
}

/// The error of a read of the file system.
fn read_error(error: &std::io::Error) -> CommandError {
    match error.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => {
            CommandError::new(ErrorKind::NotFound, "the folder does not exist")
        }
        std::io::ErrorKind::PermissionDenied => CommandError::new(ErrorKind::Io, NO_PERMISSION),
        _ => {
            tracing::warn!(command = "list_folders", %error, "a folder cannot be read");
            CommandError::new(ErrorKind::Io, "the folder cannot be read")
        }
    }
}
