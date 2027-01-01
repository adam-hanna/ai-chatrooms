//! The folder browser of the wizard on the phone (`docs/design-phone.md`,
//! section 15).
//!
//! The rules (each one has a test in `tests/folders.rs`):
//!
//! - The roots are the home folder (only when the environment names one) and
//!   the folder of each room.
//! - A query goes through three checks, in this order:
//!   1. By its text, with no call of the file system: an absolute path, not a
//!      network or device path of Windows ([`platform::path_is_remote_or_device`],
//!      also under a root), and, after `.` and `..` are removed by text, under
//!      a root (as the room has it, or its real path) with no hidden name (a
//!      name that starts with a dot) between the root and the folder.
//!      Each other path gets [`OUTSIDE_ROOTS`], whether it exists or not.
//!   2. Its real path: inside a real root, with no part between the root and
//!      the folder that the system hides ([`platform::is_hidden_entry`]: the
//!      hidden flag of macOS, the hidden attribute of Windows).
//!      When the real path cannot be resolved, the nearest entry above that
//!      exists decides: inside a root, the error of the read; inside a
//!      hidden folder, [`HIDDEN_PATH`]; outside of each root, or a broken
//!      link, [`OUTSIDE_ROOTS`]. So the answer for a path outside of the
//!      roots, or inside a hidden folder, never tells if it exists.
//!   3. After the read, the real path again: a folder that became a link
//!      during the read gives [`FOLDER_CHANGED`].
//! - A page holds folders only: no file, no hidden folder, no size and no
//!   content. A link to a folder shows only when its real path passes the
//!   check of step 2, and on Windows only when its target is no network or
//!   device path.
//! - At most [`MAX_FOLDERS`] folders, sorted by name; `more` tells that the
//!   folder has more.
//! - The mark of a git repository: each root, the folder of the page, and
//!   each folder of the page, but for the page of the home folder. There the
//!   core looks into no folder of the page (macOS asks at the computer for
//!   Desktop, Documents and Downloads); the mark comes when the user opens
//!   the folder.
//! - The roots are resolved apart from the read of a page: each one in its
//!   own blocking task with a limit of [`ROOT_LIMIT`], and at most one task
//!   for each root at a time (a second call waits for the same task). A root
//!   that does not answer in the limit is left out of that answer, and a
//!   folder in it gets [`ROOT_TIMED_OUT`].
//! - The read of a page runs in a blocking task with a limit of
//!   [`READ_LIMIT`], and at most [`MAX_READS`] of them run at the same time.
//!   A read that does not end keeps its place until it ends, so a folder
//!   that hangs cannot start more blocking threads. A call with no free
//!   place gets [`READS_BUSY`] at once. The list of the roots takes no place.
//! - At most one read for each folder (the query path by text) runs at a
//!   time. A second call for a folder whose read still runs waits for the
//!   same read, with its own limit, and takes no place. So one folder that
//!   hangs (macOS asks at the computer, a network folder) keeps one place
//!   only, and the user can choose another folder. Two different folders
//!   that hang still take both places until their system calls return.
//!
//! The command only reads the file system. It writes nothing and starts no
//! program. The limits protect the user from a long or a confusing list; they
//! are not a security boundary (design section 15). No log line holds a path:
//! a path can name the account.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::State;
use tokio::sync::{Semaphore, watch};

use super::support::{ready, store_error};
use crate::error::{CommandError, ErrorKind};
use crate::process::platform;
use crate::state::{Core, CoreState};

/// The most folders on one page.
pub const MAX_FOLDERS: usize = 500;

/// The time limit of the read of one page.
pub const READ_LIMIT: Duration = Duration::from_secs(5);

/// The time limit of the resolution of the roots, before the read of a page.
pub const ROOT_LIMIT: Duration = Duration::from_secs(2);

/// The most page reads that run at the same time.
pub const MAX_READS: usize = 2;

/// The name of the root that is the home folder.
pub const HOME_NAME: &str = "Home";

/// The message of a path that is not absolute.
pub const NOT_ABSOLUTE: &str = "the folder path is not an absolute path";

/// The message of a path outside of each root.
pub const OUTSIDE_ROOTS: &str =
    "the folder is not inside your home folder or the folder of a room; choose another folder";

/// The message of a hidden folder, or of a folder inside a hidden folder.
pub const HIDDEN_PATH: &str =
    "the folder is hidden or inside a hidden folder; choose another folder";

/// The message of a folder that changed into a link during the read.
pub const FOLDER_CHANGED: &str = "the folder changed during the read; try again";

/// The message of a read that did not end in the time limit.
pub const READ_TIMED_OUT: &str = "the folder did not answer in 5 s. A network folder can be slow, \
     or the computer asks for permission. Answer there, or choose another folder.";

/// The message of a folder of a room whose folder did not answer in the
/// limit of the roots ([`ROOT_LIMIT`]).
pub const ROOT_TIMED_OUT: &str = "the folder of this room did not answer in 2 s. A network folder \
     can be slow. Try again later, or choose another folder.";

/// The message when each place for a read is taken.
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
    /// The folder above, when the browser can open it: it is inside a root
    /// and not hidden. A room folder inside the home folder thus has the
    /// folder above it. `None` when the folder above is outside of each
    /// root or hidden, and on the list of the roots: the step up then goes
    /// to the list of the roots.
    pub parent: Option<String>,
    pub folders: Vec<FolderItem>,
    /// The folder has more than 500 folders; the page has the first 500.
    pub more: bool,
    /// The folder of the page is the top of a git repository or of a
    /// worktree. Absent on the list of the roots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub is_git_repo: Option<bool>,
}

/// One folder of a [`FolderPage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct FolderItem {
    pub name: String,
    /// The real path: for a link, the path of its target.
    pub path: String,
    /// The folder holds `.git`. Always `false` on the page of the home
    /// folder: the core does not look into those folders.
    pub is_git_repo: bool,
}

/// A hook that runs at the start of each blocking task, with the path of
/// the query (a page) or of the root. Tests use it to make a read that
/// hangs.
#[cfg(any(test, feature = "test-support"))]
pub type ReadHook = Arc<dyn Fn(Option<&str>) + Send + Sync>;

/// The facts of a root: its real path and the mark of a git repository.
/// `None`: the root does not exist or is not a folder.
type RootFacts = Option<(PathBuf, bool)>;

/// The task that resolves one root, while it runs, and its start: each call
/// that needs the root waits for the same answer.
type Resolving = (watch::Receiver<Option<RootFacts>>, tokio::time::Instant);

/// The read of one page, while it runs: each call for the same folder waits
/// for the same answer.
type Reading = watch::Receiver<Option<Result<FolderPage, CommandError>>>;

/// Removes the read of a folder from the list of the reads that run, when
/// the read ends (also when its task stops with a panic).
struct ReadEntry {
    map: Arc<Mutex<HashMap<PathBuf, Reading>>>,
    key: PathBuf,
}

impl Drop for ReadEntry {
    fn drop(&mut self) {
        self.map
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.key);
    }
}

/// The limits of the reads: the time limits and the places. The command
/// uses one browser for the whole app ([`FolderBrowser::shared`]).
#[derive(Clone)]
pub struct FolderBrowser {
    limit: Duration,
    root_limit: Duration,
    places: Arc<Semaphore>,
    resolving: Arc<Mutex<HashMap<PathBuf, Resolving>>>,
    reading: Arc<Mutex<HashMap<PathBuf, Reading>>>,
    #[cfg(any(test, feature = "test-support"))]
    hook: Option<ReadHook>,
    #[cfg(any(test, feature = "test-support"))]
    root_hook: Option<ReadHook>,
    #[cfg(any(test, feature = "test-support"))]
    checked_hook: Option<ReadHook>,
}

impl FolderBrowser {
    /// A browser with its own places, this limit for a page and
    /// [`ROOT_LIMIT`] (or `limit` when it is shorter) for the roots.
    pub fn new(limit: Duration) -> Self {
        Self {
            limit,
            root_limit: ROOT_LIMIT.min(limit),
            places: Arc::new(Semaphore::new(MAX_READS)),
            resolving: Arc::default(),
            reading: Arc::default(),
            #[cfg(any(test, feature = "test-support"))]
            hook: None,
            #[cfg(any(test, feature = "test-support"))]
            root_hook: None,
            #[cfg(any(test, feature = "test-support"))]
            checked_hook: None,
        }
    }

    /// The browser of the app: [`READ_LIMIT`], [`ROOT_LIMIT`] and
    /// [`MAX_READS`] places.
    pub fn shared() -> &'static Self {
        static SHARED: OnceLock<FolderBrowser> = OnceLock::new();
        SHARED.get_or_init(|| Self::new(READ_LIMIT))
    }

    /// This browser with a hook at the start of each page read (tests).
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_hook(mut self, hook: ReadHook) -> Self {
        self.hook = Some(hook);
        self
    }

    /// This browser with a hook at the start of the resolution of each root
    /// (tests).
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_root_hook(mut self, hook: ReadHook) -> Self {
        self.root_hook = Some(hook);
        self
    }

    /// This browser with a hook in a page read after the check of the real
    /// path and before the read of the folder (tests).
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_checked_hook(mut self, hook: ReadHook) -> Self {
        self.checked_hook = Some(hook);
        self
    }

    /// This browser with another limit for the roots (tests: a root limit
    /// that is shorter than the limit of a page).
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_root_limit(mut self, root_limit: Duration) -> Self {
        self.root_limit = root_limit;
        self
    }

    /// The count of free places (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn free_places(&self) -> usize {
        self.places.available_permits()
    }

    /// The count of roots whose resolution still runs (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn roots_in_flight(&self) -> usize {
        self.resolving
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// The facts of each candidate, each in its own blocking task, at most
    /// until `deadline`. `None`: the task of the candidate did not end in
    /// time (the root does not answer).
    async fn resolve_roots(
        &self,
        candidates: &[PathBuf],
        deadline: tokio::time::Instant,
    ) -> Vec<Option<RootFacts>> {
        let waits: Vec<Resolving> = candidates
            .iter()
            .map(|candidate| self.resolving_task(candidate))
            .collect();
        let mut facts = Vec::with_capacity(waits.len());
        for (mut wait, started) in waits {
            // A task that runs for longer than the limit already: the root
            // does not answer, and this call does not wait for it again.
            if started + self.root_limit < tokio::time::Instant::now() {
                facts.push(None);
                continue;
            }
            let answer = tokio::time::timeout_at(deadline, wait.wait_for(Option::is_some)).await;
            facts.push(match answer {
                Ok(Ok(value)) => value.clone(),
                // The task ended with no answer: the root is not available.
                Ok(Err(_)) => Some(None),
                Err(_) => None,
            });
        }
        facts
    }

    /// The task that resolves `candidate`: the one that runs, else a new one.
    fn resolving_task(&self, candidate: &Path) -> Resolving {
        let mut resolving = self
            .resolving
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(wait) = resolving.get(candidate) {
            return wait.clone();
        }
        let (send, wait) = watch::channel(None);
        let wait = (wait, tokio::time::Instant::now());
        resolving.insert(candidate.to_path_buf(), wait.clone());
        drop(resolving);
        let map = Arc::clone(&self.resolving);
        let candidate = candidate.to_path_buf();
        #[cfg(any(test, feature = "test-support"))]
        let hook = self.root_hook.clone();
        // The task is not awaited here: a root that hangs keeps only its own
        // thread, and the next call waits for the same task.
        drop(tokio::task::spawn_blocking(move || {
            #[cfg(any(test, feature = "test-support"))]
            if let Some(hook) = hook {
                hook(candidate.to_str());
            }
            let facts = platform::canonicalize(&candidate)
                .ok()
                .filter(|real| real.is_dir())
                .map(|real| {
                    let git = is_git_repo(&real);
                    (real, git)
                });
            send.send_replace(Some(facts));
            map.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&candidate);
        }));
        wait
    }

    /// The read of the page of `path`: the one that runs, else a new one in
    /// a free place. `None`: no read of `path` runs and no place is free.
    fn read_task(&self, roots: Roots, path: PathBuf) -> Option<Reading> {
        let mut reading = self.reading.lock().unwrap_or_else(PoisonError::into_inner);
        // A read of the same folder still runs: wait for it, with no place.
        if let Some(wait) = reading.get(&path) {
            return Some(wait.clone());
        }
        let place = Arc::clone(&self.places).try_acquire_owned().ok()?;
        let (send, wait) = watch::channel(None);
        reading.insert(path.clone(), wait.clone());
        drop(reading);
        let entry = ReadEntry {
            map: Arc::clone(&self.reading),
            key: path.clone(),
        };
        #[cfg(any(test, feature = "test-support"))]
        let (hook, checked_hook) = (self.hook.clone(), self.checked_hook.clone());
        // The task is not awaited here: the caller waits for its answer up to
        // its limit. The place stays taken until the read ends, also after
        // the time limit: a folder that hangs keeps its thread.
        drop(tokio::task::spawn_blocking(move || {
            let _place = place;
            // Dropped after the answer is sent: a later call starts a new read.
            let _entry = entry;
            #[cfg(any(test, feature = "test-support"))]
            if let Some(hook) = hook {
                hook(path.to_str());
            }
            #[cfg(any(test, feature = "test-support"))]
            let checked = |path: &Path| {
                if let Some(hook) = &checked_hook {
                    hook(path.to_str());
                }
            };
            #[cfg(not(any(test, feature = "test-support")))]
            let checked = |_: &Path| {};
            send.send_replace(Some(read_page(&roots, &path, checked)));
        }));
        Some(wait)
    }
}

/// The folders of one folder, or the roots.
///
/// # Errors
///
/// Returns a [`CommandError`]: `invalid` for a path that is not absolute,
/// that is outside of each root, that is hidden or that is not a folder;
/// `not_found` for a folder that does not exist; `io` for a folder that the
/// app cannot read; `unavailable` for a read over the time limit or with no
/// free place.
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

/// The roots of one call, from the candidates that answered in time.
struct Roots {
    /// Each root by text and by its real path: the check by text of a query.
    by_text: Vec<PathBuf>,
    /// Each candidate (by text) that did not answer in time.
    silent: Vec<PathBuf>,
    /// The real path and the git mark of each root that answered, with no
    /// double, in the order of `candidates`.
    real: Vec<(PathBuf, bool)>,
    /// The real path of the home folder, when it answered.
    real_home: Option<PathBuf>,
}

impl Roots {
    fn real_paths(&self) -> Vec<PathBuf> {
        self.real.iter().map(|(path, _)| path.clone()).collect()
    }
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
    let path = match &query.path {
        None => None,
        Some(path) => {
            let path = Path::new(path);
            if !path.is_absolute() {
                return Err(CommandError::new(ErrorKind::Invalid, NOT_ABSOLUTE));
            }
            if platform::path_is_remote_or_device(path) {
                return Err(outside());
            }
            Some(lexical(path))
        }
    };

    let home = core
        .providers()
        .env()
        .home()
        .map(PathBuf::from)
        .filter(|home| home.is_absolute() && !platform::path_is_remote_or_device(home))
        .map(|home| lexical(&home));
    let rooms = core
        .store()
        .rooms()
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    let mut candidates: Vec<PathBuf> = home.iter().cloned().collect();
    for room in rooms.into_iter().filter_map(|room| room.repo_path) {
        let room = Path::new(&room);
        if room.is_absolute() && !platform::path_is_remote_or_device(room) {
            let room = lexical(room);
            if !candidates.contains(&room) {
                candidates.push(room);
            }
        }
    }

    // The roots first, apart from the places of the page reads.
    let started = tokio::time::Instant::now();
    let facts = browser
        .resolve_roots(&candidates, started + browser.root_limit)
        .await;
    let mut real: Vec<(PathBuf, bool)> = Vec::new();
    let mut real_home = None;
    let mut by_text = Vec::new();
    let mut silent = Vec::new();
    for (index, (candidate, fact)) in candidates.into_iter().zip(facts).enumerate() {
        let Some(fact) = fact else {
            silent.push(candidate);
            continue;
        };
        let Some((path, git)) = fact else { continue };
        if index == 0 && home.is_some() {
            real_home = Some(path.clone());
        }
        by_text.push(candidate);
        by_text.push(path.clone());
        if !real.iter().any(|(known, _)| *known == path) {
            real.push((path, git));
        }
    }
    let roots = Roots {
        by_text,
        silent,
        real,
        real_home,
    };

    let Some(path) = path else {
        return Ok(roots_page(&roots));
    };
    // The check by text: no call of the file system for a path that is not
    // under a root.
    match place_by_text(&path, &roots.by_text) {
        Place::Allowed => {}
        Place::Hidden => return Err(CommandError::new(ErrorKind::Invalid, HIDDEN_PATH)),
        // A root that does not answer is not read again for its folders.
        Place::Outside if place_by_text(&path, &roots.silent) != Place::Outside => {
            return Err(CommandError::new(ErrorKind::Unavailable, ROOT_TIMED_OUT));
        }
        Place::Outside => return Err(outside()),
    }

    let Some(mut read) = browser.read_task(roots, path) else {
        tracing::warn!(command = COMMAND, "each place for a folder read is taken");
        return Err(CommandError::new(ErrorKind::Unavailable, READS_BUSY));
    };
    let answer = tokio::time::timeout(browser.limit, read.wait_for(Option::is_some))
        .await
        .map(|answer| answer.map(|value| value.clone()));
    match answer {
        Ok(Ok(Some(Ok(page)))) => Ok(page),
        Ok(Ok(Some(Err(error)))) => {
            tracing::debug!(command = COMMAND, kind = ?error.kind, "the command failed");
            Err(error)
        }
        // The task ended with no answer (a panic).
        Ok(Ok(None) | Err(_)) => {
            tracing::warn!(command = COMMAND, "the folder read ended with no answer");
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

fn outside() -> CommandError {
    CommandError::new(ErrorKind::Invalid, OUTSIDE_ROOTS)
}

/// The list of the roots. It reads nothing more: the facts come from the
/// resolution of the roots.
fn roots_page(roots: &Roots) -> FolderPage {
    let folders = roots
        .real
        .iter()
        .filter_map(|(root, git)| {
            let name = if roots.real_home.as_ref() == Some(root) {
                HOME_NAME.to_owned()
            } else {
                root.file_name()?.to_str()?.to_owned()
            };
            Some(FolderItem {
                name,
                path: root.to_str()?.to_owned(),
                is_git_repo: *git,
            })
        })
        .collect();
    FolderPage {
        path: None,
        parent: None,
        folders,
        more: false,
        is_git_repo: None,
    }
}

/// `path` with `.` and `..` removed by text, with no call of the file
/// system. A `..` at the top stays at the top, as the system does.
fn lexical(path: &Path) -> PathBuf {
    let mut parts: Vec<Component<'_>> = Vec::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(parts.last(), Some(Component::Normal(_))) {
                    parts.pop();
                }
            }
            other => parts.push(other),
        }
    }
    parts.iter().collect()
}

/// Where a path is for the browser.
#[derive(Debug, PartialEq, Eq)]
enum Place {
    /// Inside a root, with no hidden part between the root and the folder.
    Allowed,
    /// Inside a root, but each way from a root has a hidden part.
    Hidden,
    Outside,
}

/// The place of `path` by its text: a name with a dot is hidden.
fn place_by_text(path: &Path, roots: &[PathBuf]) -> Place {
    place_with(path, roots, |_, name| name.starts_with('.'))
}

/// The place of the real path `real`: a name with a dot, and an entry that
/// the system hides, are hidden. Reads the metadata of each part below the
/// root.
fn place_on_disk(real: &Path, roots: &[PathBuf]) -> Place {
    place_with(real, roots, |part, name| {
        name.starts_with('.')
            || part
                .symlink_metadata()
                .is_ok_and(|meta| platform::is_hidden_entry(&meta))
    })
}

/// The place of `path` with the roots and the test of a hidden part. The
/// compare is by components.
fn place_with(path: &Path, roots: &[PathBuf], hidden: impl Fn(&Path, &str) -> bool) -> Place {
    let mut place = Place::Outside;
    for root in roots {
        let Ok(below) = path.strip_prefix(root) else {
            continue;
        };
        let mut part = root.clone();
        let mut seen_hidden = false;
        for name in below.components() {
            part.push(name);
            let name = name.as_os_str().to_str().unwrap_or(".");
            if hidden(&part, name) {
                seen_hidden = true;
                break;
            }
        }
        if !seen_hidden {
            return Place::Allowed;
        }
        place = Place::Hidden;
    }
    place
}

/// The page of `path`. Runs in a blocking task. `path` passed the check by
/// text. `checked` runs after the check of the real path (a hook of the
/// tests).
fn read_page(
    roots: &Roots,
    path: &Path,
    checked: impl Fn(&Path),
) -> Result<FolderPage, CommandError> {
    let real_roots = roots.real_paths();
    let real = platform::canonicalize(path).map_err(|error| unresolved(roots, path, &error))?;
    match place_on_disk(&real, &real_roots) {
        Place::Allowed => {}
        Place::Hidden => return Err(CommandError::new(ErrorKind::Invalid, HIDDEN_PATH)),
        Place::Outside => return Err(outside()),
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
    checked(path);
    // The page of the home folder looks into no folder of the page.
    let marks = roots.real_home.as_deref() != Some(real.as_path());
    let (folders, more) = read_folders(&real, &real_roots, marks)?;
    // A folder that changed into a link during the read: its names can come
    // from another folder.
    if platform::canonicalize(path).ok().as_deref() != Some(real.as_path()) {
        return Err(CommandError::new(ErrorKind::Unavailable, FOLDER_CHANGED));
    }
    let parent = real
        .parent()
        .filter(|parent| place_on_disk(parent, &real_roots) == Place::Allowed)
        .and_then(Path::to_str)
        .map(str::to_owned);
    Ok(FolderPage {
        path: Some(text.to_owned()),
        parent,
        folders,
        more,
        is_git_repo: Some(is_git_repo(&real)),
    })
}

/// The error of a path under a root (by text) whose real path cannot be
/// resolved. The nearest entry above that exists decides, so that a path
/// outside of each root (through a link) gets [`OUTSIDE_ROOTS`], and a path
/// in a hidden folder (through a link) gets [`HIDDEN_PATH`], whether it
/// exists or not.
fn unresolved(roots: &Roots, path: &Path, error: &std::io::Error) -> CommandError {
    let real_roots = roots.real_paths();
    let mut entry = Some(path);
    while let Some(current) = entry {
        if current.symlink_metadata().is_ok() {
            return match platform::canonicalize(current) {
                // A broken link, or a loop of links, leads nowhere inside a
                // root.
                Err(_) => outside(),
                Ok(real) => match place_on_disk(&real, &real_roots) {
                    Place::Outside => outside(),
                    Place::Hidden => CommandError::new(ErrorKind::Invalid, HIDDEN_PATH),
                    Place::Allowed => read_error(error),
                },
            };
        }
        entry = current.parent();
    }
    outside()
}

/// Tells if the folder is the top of a git repository or of a worktree: it
/// holds `.git` (a folder, or a file in a worktree).
fn is_git_repo(folder: &Path) -> bool {
    folder.join(".git").symlink_metadata().is_ok()
}

/// The folders of `real`, sorted by name, at most [`MAX_FOLDERS`], and if it
/// has more. `marks`: look for `.git` in each folder.
fn read_folders(
    real: &Path,
    roots: &[PathBuf],
    marks: bool,
) -> Result<(Vec<FolderItem>, bool), CommandError> {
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
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if platform::is_hidden_entry(&meta) {
            continue;
        }
        let kind = meta.file_type();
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
            // Only a link to a folder that the browser can open shows, at its
            // real path. A link to a network or device path is not followed.
            let Ok(target) = std::fs::read_link(&path) else {
                continue;
            };
            if platform::link_target_is_remote_or_device(&target) {
                continue;
            }
            match platform::canonicalize(&path) {
                Ok(target)
                    if target.is_dir() && place_on_disk(&target, roots) == Place::Allowed =>
                {
                    target
                }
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
            is_git_repo: marks && is_git_repo(&path),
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
