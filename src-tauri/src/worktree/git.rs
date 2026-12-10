//! The git runs of the worktree manager (`docs/design-m2.md`, section 9).
//!
//! Each run is a recorded child of the spawner (owner [`GIT_OWNER`]), in `/`,
//! with `-C <folder>`, the agent environment, `GIT_TERMINAL_PROMPT=0` and a
//! time limit ([`Limits`]). Each run that only reads also gets
//! `GIT_OPTIONAL_LOCKS=0`. git output goes only to the error texts and to
//! debug logs.
//!
//! Each step that reads or changes the worktree list of a repository
//! (`<common dir>/worktrees/`) holds the lock of that repository
//! ([`lock_repo`]). git does not support two `git worktree add` runs on one
//! repository at the same time: one of them can fail with
//! `failed to read .git/worktrees/<name>/commondir` (issue #253). The locked
//! steps run in a task of their own that holds the lock ([`locked`]), so a
//! caller that drops its future does not release the lock while a git run
//! of those steps still runs (issue #248).
//!
//! The manager changes only the git state of the plan: the worktree at its
//! path (in `<repo>/.aichatrooms/worktrees/`), its branch (made by this
//! manager) and the exclude line. It never runs a command that changes each
//! worktree of the repository, such as `git worktree prune`.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::io::AsyncReadExt;

use super::plan::{APP_DIR, BRANCH_PREFIX};
use super::{GIT_OWNER, Git, WorktreeError, WorktreePlan};
use crate::model::{MemberId, RepoInfo, WorktreeStatus};
use crate::process::launcher::PIPE_GRACE;
use crate::process::platform;
use crate::process::{ChildControl, ChildSpec, ExitInfo, GracefulSignal, ManagedChild};

/// The folder of the worktrees in [`APP_DIR`].
const WORKTREES_DIR: &str = "worktrees";

/// The git of the system when the `PATH` of the agents has none.
const SYSTEM_GIT: &str = "/usr/bin/git";

/// The line of `<git dir>/info/exclude` that hides the folder of the app
/// (decision 2, section 15).
pub(super) const EXCLUDE_LINE: &str = "/.aichatrooms/";

/// The maximum bytes of stdout and of stderr of one run.
const MAX_OUTPUT: usize = 4 * 1024 * 1024;

/// The maximum characters of git output in an error text.
const MAX_MESSAGE: usize = 400;

/// The wait after the graceful signal when `worktree add` passes its limit.
/// git removes its half-made worktree when it gets `SIGTERM`.
const ADD_STOP_GRACE: Duration = Duration::from_secs(2);

/// The time limits of the git runs.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    /// `git worktree add`: 30 s.
    pub(super) add: Duration,
    /// Each other run: 10 s.
    pub(super) other: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            add: Duration::from_secs(30),
            other: Duration::from_secs(10),
        }
    }
}

/// The output of a git run that ended.
#[derive(Debug)]
struct Output {
    exit: ExitInfo,
    stdout: String,
    stderr: String,
}

impl Output {
    fn success(&self) -> bool {
        self.exit.code == Some(0)
    }

    /// The error of a failed run at `step`: the error output of git, or the
    /// exit when git wrote none.
    fn error(&self, step: &'static str) -> WorktreeError {
        if platform::git_stub_without_tools(&self.stderr) {
            return WorktreeError::GitNotFound;
        }
        let text = self.stderr.trim();
        let message = if text.is_empty() {
            match (self.exit.code, self.exit.signal) {
                (Some(code), _) => format!("exit code {code}"),
                (None, Some(signal)) => format!("signal {signal}"),
                (None, None) => "no exit status".to_owned(),
            }
        } else {
            short(text)
        };
        WorktreeError::Git { step, message }
    }
}

/// At most [`MAX_MESSAGE`] characters of `text`.
fn short(text: &str) -> String {
    match text.char_indices().nth(MAX_MESSAGE) {
        Some((index, _)) => format!("{}…", &text[..index]),
        None => text.to_owned(),
    }
}

/// One git run: the folder of `-C`, the arguments and the step name of its
/// errors.
struct Run<'a> {
    dir: &'a Path,
    args: Vec<OsString>,
    step: &'static str,
    /// `GIT_OPTIONAL_LOCKS=0`: a read that does not refresh the index.
    read_only: bool,
    /// `worktree add`: the longer limit and a grace at the stop.
    add: bool,
}

impl<'a> Run<'a> {
    /// A run that only reads.
    fn read(dir: &'a Path, step: &'static str, args: &[&OsStr]) -> Self {
        Self {
            dir,
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            step,
            read_only: true,
            add: false,
        }
    }

    /// A run that changes the repository.
    fn write(dir: &'a Path, step: &'static str, args: &[&OsStr]) -> Self {
        Self {
            read_only: false,
            ..Self::read(dir, step, args)
        }
    }

    /// `git worktree add`.
    fn add(dir: &'a Path, args: &[&OsStr]) -> Self {
        Self {
            add: true,
            ..Self::write(dir, "worktree add", args)
        }
    }
}

/// `&str` as `&OsStr`, for the argument lists.
fn os(text: &str) -> &OsStr {
    OsStr::new(text)
}

/// Finds git: the first executable `git` in the absolute directories of
/// `path_var`, then `fallback`.
pub(super) fn find_git(path_var: Option<&OsStr>, fallback: &Path) -> Option<PathBuf> {
    path_var
        .into_iter()
        .flat_map(std::env::split_paths)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("git"))
        .chain(std::iter::once(fallback.to_path_buf()))
        .find(|candidate| platform::is_executable_file(candidate))
}

/// Runs git as a recorded child and collects its output. A run that does not
/// end in its time limit is stopped and gives [`WorktreeError::Timeout`].
async fn run(git: &Git, run: Run<'_>) -> Result<Output, WorktreeError> {
    let program =
        find_git(git.env.get("PATH"), Path::new(SYSTEM_GIT)).ok_or(WorktreeError::GitNotFound)?;
    let (limit, grace) = if run.add {
        (git.limits.add, ADD_STOP_GRACE)
    } else {
        (git.limits.other, Duration::ZERO)
    };
    let mut args = vec![OsString::from("-C"), run.dir.as_os_str().to_owned()];
    args.extend(run.args);
    let mut extra_env = vec![("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned())];
    if run.read_only {
        extra_env.push(("GIT_OPTIONAL_LOCKS".to_owned(), "0".to_owned()));
    }
    let spec = ChildSpec {
        owner: GIT_OWNER.to_owned(),
        program,
        args,
        env: Arc::clone(&git.env),
        extra_env,
        cwd: PathBuf::from("/"),
        graceful: GracefulSignal::Term,
    };
    let ManagedChild {
        stdin,
        stdout,
        stderr,
        mut control,
    } = git.spawner.spawn(spec).await.map_err(|error| {
        tracing::debug!(step = run.step, %error, "cannot start git");
        match error {
            crate::process::ProcessError::Spawn { source, .. }
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                WorktreeError::GitNotFound
            }
            error => WorktreeError::Git {
                step: run.step,
                message: error.to_string(),
            },
        }
    })?;
    // git reads no input.
    drop(stdin);
    let reads = async { tokio::try_join!(read_limited(stdout), read_limited(stderr)) };
    let outcome = tokio::time::timeout(limit, collect(reads, &mut control)).await;
    let result = match outcome {
        Ok(Ok((exit, (stdout, stderr)))) => Ok(Output {
            exit,
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        }),
        Ok(Err(message)) => Err(WorktreeError::Git {
            step: run.step,
            message,
        }),
        Err(_) => Err(WorktreeError::Timeout(run.step)),
    };
    match &result {
        Ok(output) => tracing::debug!(
            step = run.step,
            code = ?output.exit.code,
            signal = ?output.exit.signal,
            stderr = %output.stderr.trim(),
            "a git run ended"
        ),
        Err(error) => {
            let exit = control.stop(grace).await;
            tracing::debug!(
                step = run.step,
                %error,
                code = ?exit.code,
                signal = ?exit.signal,
                "a git run is stopped"
            );
        }
    }
    result
}

/// What ends first in [`collect`].
enum First {
    Output(Result<(Vec<u8>, Vec<u8>), String>),
    Exit(ExitInfo),
}

/// Waits for the output and the end of git. When git ends first, `wait`
/// already stopped its group (I1). Output that stays open [`PIPE_GRACE`]
/// after that is an error.
async fn collect<F>(
    reads: F,
    control: &mut ChildControl,
) -> Result<(ExitInfo, (Vec<u8>, Vec<u8>)), String>
where
    F: std::future::Future<Output = Result<(Vec<u8>, Vec<u8>), String>>,
{
    tokio::pin!(reads);
    let first = tokio::select! {
        output = &mut reads => First::Output(output),
        exit = control.wait() => First::Exit(exit),
    };
    match first {
        First::Output(output) => {
            let output = output?;
            Ok((control.wait().await, output))
        }
        First::Exit(exit) => match tokio::time::timeout(PIPE_GRACE, reads).await {
            Ok(output) => Ok((exit, output?)),
            Err(_) => {
                Err("git exited, and a process that it started keeps its output open".to_owned())
            }
        },
    }
}

/// Reads a pipe to its end. More than [`MAX_OUTPUT`] bytes is an error.
async fn read_limited<R: tokio::io::AsyncRead + Unpin>(pipe: R) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let limit = u64::try_from(MAX_OUTPUT).unwrap_or(u64::MAX);
    pipe.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .await
        .map_err(|error| format!("cannot read the output of git: {error}"))?;
    if bytes.len() > MAX_OUTPUT {
        return Err(format!(
            "the output of git is larger than {MAX_OUTPUT} bytes"
        ));
    }
    Ok(bytes)
}

/// Runs git and returns its output when it exits with 0.
async fn run_ok(git: &Git, step: Run<'_>) -> Result<Output, WorktreeError> {
    let name = step.step;
    let output = run(git, step).await?;
    if output.success() {
        Ok(output)
    } else {
        Err(output.error(name))
    }
}

/// The first line of the output.
fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("").trim_end()
}

/// The top-level folder of the repository that holds `path`: one
/// `git rev-parse --show-toplevel` (review of PR #251). A folder that is not
/// in a repository gives the error of git.
pub(super) async fn toplevel(git: &Git, path: &Path) -> Result<PathBuf, WorktreeError> {
    let output = run_ok(
        git,
        Run::read(path, "rev-parse", &[os("rev-parse"), os("--show-toplevel")]),
    )
    .await?;
    Ok(PathBuf::from(first_line(&output.stdout)))
}

/// The git state of a folder. It never fails: a failure is in
/// [`RepoInfo::error`].
pub(super) async fn inspect(git: &Git, path: &Path) -> RepoInfo {
    let shown = path.to_string_lossy().into_owned();
    let toplevel = match toplevel(git, path).await {
        Ok(toplevel) => toplevel.to_string_lossy().into_owned(),
        Err(error) => return RepoInfo::not_a_repo(shown, Some(error.to_string())),
    };
    let mut info = RepoInfo {
        path: shown,
        is_git: true,
        toplevel: Some(toplevel.clone()),
        branch: None,
        branches: Vec::new(),
        dirty: false,
        error: None,
    };
    let top = Path::new(&toplevel);
    let mut errors = Vec::new();
    match run(
        git,
        Run::read(
            top,
            "symbolic-ref",
            &[os("symbolic-ref"), os("--quiet"), os("--short"), os("HEAD")],
        ),
    )
    .await
    {
        // Exit 1 with no output: a detached HEAD.
        Ok(output) if output.success() => info.branch = Some(first_line(&output.stdout).to_owned()),
        Ok(output) if output.exit.code == Some(1) && output.stderr.trim().is_empty() => {}
        Ok(output) => errors.push(output.error("symbolic-ref")),
        Err(error) => errors.push(error),
    }
    match run_ok(
        git,
        Run::read(
            top,
            "for-each-ref",
            &[
                os("for-each-ref"),
                os("--format=%(refname:short)"),
                os("refs/heads"),
            ],
        ),
    )
    .await
    {
        Ok(output) => {
            info.branches = output
                .stdout
                .lines()
                .map(str::trim_end)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect();
        }
        Err(error) => errors.push(error),
    }
    match dirty(git, top).await {
        Ok(dirty) => info.dirty = dirty,
        Err(error) => errors.push(error),
    }
    info.error = errors.first().map(ToString::to_string);
    info
}

/// Tells if the checkout at `dir` has uncommitted changes, also untracked
/// files.
async fn dirty(git: &Git, dir: &Path) -> Result<bool, WorktreeError> {
    let output = run_ok(
        git,
        Run::read(dir, "status", &[os("status"), os("--porcelain")]),
    )
    .await?;
    Ok(!output.stdout.trim().is_empty())
}

/// One entry of `git worktree list --porcelain`.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) path: PathBuf,
    /// The short branch name. `None` for a detached HEAD or a bare entry.
    pub(super) branch: Option<String>,
    /// git sees that the folder of the entry is gone.
    pub(super) prunable: bool,
}

/// Parses the output of `git worktree list --porcelain`.
pub(super) fn parse_worktree_list(text: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut current: Option<Entry> = None;
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            entries.extend(current.take());
            current = Some(Entry {
                path: PathBuf::from(path),
                ..Entry::default()
            });
        } else if let Some(entry) = current.as_mut() {
            if let Some(branch) = line.strip_prefix("branch ") {
                let branch = branch.strip_prefix("refs/heads/").unwrap_or(branch);
                entry.branch = Some(branch.to_owned());
            } else if line == "prunable" || line.starts_with("prunable ") {
                entry.prunable = true;
            }
        }
    }
    entries.extend(current);
    entries
}

/// The repository of a plan.
#[derive(Debug, Clone)]
struct Repo {
    /// The real path of the common git folder. It holds the worktree list,
    /// and it is the key of [`lock_repo`].
    common_dir: PathBuf,
    /// The worktree path of the plan, under the real path of the repository,
    /// so that it compares with the paths that git prints.
    path: PathBuf,
}

/// The real path of `path` when it exists, else `path`.
fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Checks that the plan names a worktree of the app: the path is
/// `<repo>/.aichatrooms/worktrees/<room>/<member>` with no symbolic link
/// after `<repo>`, and the branch starts with `aichatrooms/`. Returns the
/// path under `real_repo`. A path from an old row or a link in the
/// repository thus never makes git write outside the folder of the app.
fn check_layout(plan: &WorktreePlan, real_repo: &Path) -> Result<PathBuf, WorktreeError> {
    let taken = || WorktreeError::PathTaken(plan.path.clone());
    let rest = plan.path.strip_prefix(&plan.repo).map_err(|_| taken())?;
    let parts: Vec<Component<'_>> = rest.components().collect();
    let layout = matches!(
        parts.as_slice(),
        [
            Component::Normal(app),
            Component::Normal(worktrees),
            Component::Normal(_),
            Component::Normal(_),
        ] if *app == APP_DIR && *worktrees == WORKTREES_DIR
    );
    if !layout {
        return Err(taken());
    }
    let mut folder = real_repo.to_path_buf();
    for part in &parts {
        folder.push(part);
        if std::fs::symlink_metadata(&folder).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(taken());
        }
    }
    let branch_ok = plan
        .branch
        .strip_prefix(BRANCH_PREFIX)
        .is_some_and(|rest| rest.starts_with('/') && rest.len() > 1);
    if !branch_ok || plan.branch.starts_with('-') {
        return Err(WorktreeError::Git {
            step: "plan",
            message: format!("{} is not a branch of the app", plan.branch),
        });
    }
    Ok(folder)
}

/// Opens the repository of a plan. `NotARepo` when `plan.repo` is not the
/// top-level folder of a repository: a folder inside a repository would put
/// the worktrees where the exclude line does not hide them.
async fn open_repo(git: &Git, plan: &WorktreePlan) -> Result<Repo, WorktreeError> {
    let output = run(
        git,
        Run::read(
            &plan.repo,
            "rev-parse",
            &[
                os("rev-parse"),
                os("--show-toplevel"),
                os("--git-common-dir"),
            ],
        ),
    )
    .await?;
    let not_a_repo = || WorktreeError::NotARepo(plan.repo.clone());
    if !output.success() {
        return match output.error("rev-parse") {
            WorktreeError::GitNotFound => Err(WorktreeError::GitNotFound),
            error => {
                tracing::debug!(%error, "the repository of a worktree is not a git repository");
                Err(not_a_repo())
            }
        };
    }
    let mut lines = output.stdout.lines();
    let (Some(toplevel), Some(common_dir)) = (lines.next(), lines.next()) else {
        return Err(not_a_repo());
    };
    let real_repo = std::fs::canonicalize(&plan.repo).map_err(|_| not_a_repo())?;
    if real(Path::new(toplevel)) != real_repo {
        tracing::debug!("the repository path of a worktree is not the top-level folder");
        return Err(not_a_repo());
    }
    let common_dir = PathBuf::from(common_dir);
    // A relative common directory is relative to the folder of `-C`.
    let common_dir = real(&if common_dir.is_absolute() {
        common_dir
    } else {
        real_repo.join(common_dir)
    });
    let path = check_layout(plan, &real_repo)?;
    Ok(Repo { common_dir, path })
}

/// One async lock for each repository, keyed by the real path of its common
/// git folder. An entry that no call holds or waits for is removed at the
/// next lookup.
static REPO_LOCKS: Mutex<BTreeMap<PathBuf, Arc<tokio::sync::Mutex<()>>>> =
    Mutex::new(BTreeMap::new());

/// Waits for the lock of the repository. Each git step that reads or changes
/// the worktree list (`worktree list`, `worktree add`, `worktree remove`,
/// and the checks between them) runs under it, so two members of one
/// repository never run them at the same time. The key is the common git
/// folder and not the top-level folder: a linked worktree of the user and
/// its main checkout share one worktree list.
async fn lock_repo(repo: &Repo) -> tokio::sync::OwnedMutexGuard<()> {
    let lock = {
        let mut locks = REPO_LOCKS.lock().unwrap_or_else(PoisonError::into_inner);
        locks.retain(|_, lock| Arc::strong_count(lock) > 1);
        Arc::clone(locks.entry(repo.common_dir.clone()).or_default())
    };
    lock.lock_owned().await
}

/// Runs `steps` under the lock of the repository, in a task that owns the
/// lock (issue #248). When the caller drops its future, the task still runs
/// the steps to their end, and only then releases the lock. So another call
/// for the same repository never starts a worktree step while a git run of
/// a dropped call still runs. A first start of the supervisor is not
/// dropped (`docs/design-m2.md`, section 6.4); the lock covers the other
/// calls.
///
/// The task is detached on purpose (review of PR #256, P3-1): it holds no
/// core token, and no `JoinSet` of the core owns it, so `Core::abort` does
/// not stop it. It ends within the time limits of its git runs. At an app
/// quit it can start a git run after `ProcessManager::stop_all`; each run
/// is a recorded child of the spawner, so the watchdog stops it when the
/// core ends.
async fn locked<T, F>(repo: &Repo, steps: F) -> Result<T, WorktreeError>
where
    T: Send + 'static,
    F: std::future::Future<Output = Result<T, WorktreeError>> + Send + 'static,
{
    let guard = lock_repo(repo).await;
    let task = tokio::spawn(async move {
        let result = steps.await;
        drop(guard);
        result
    });
    task.await.map_err(|error| WorktreeError::Git {
        step: "worktree lock",
        message: error.to_string(),
    })?
}

/// Each worktree of the repository.
async fn worktrees(git: &Git, plan: &WorktreePlan) -> Result<Vec<Entry>, WorktreeError> {
    let output = run_ok(
        git,
        Run::read(
            &plan.repo,
            "worktree list",
            &[os("worktree"), os("list"), os("--porcelain")],
        ),
    )
    .await?;
    Ok(parse_worktree_list(&output.stdout))
}

/// The entry of the path of the plan, if any.
fn entry_at<'a>(entries: &'a [Entry], repo: &Repo) -> Option<&'a Entry> {
    let wanted = real(&repo.path);
    entries
        .iter()
        .find(|entry| entry.path == repo.path || real(&entry.path) == wanted)
}

/// Tells if the folder at the path of the plan is a working tree of its own
/// (its top-level folder is the path itself), and not a plain folder at a
/// stale entry, which git would see as a part of the main checkout.
async fn is_own_worktree(git: &Git, repo: &Repo) -> Result<bool, WorktreeError> {
    let output = run(
        git,
        Run::read(
            &repo.path,
            "rev-parse",
            &[os("rev-parse"), os("--show-toplevel")],
        ),
    )
    .await?;
    Ok(output.success() && real(Path::new(first_line(&output.stdout))) == real(&repo.path))
}

/// The commit of a reference, or `None` when it does not exist.
async fn commit_of(
    git: &Git,
    plan: &WorktreePlan,
    reference: &str,
) -> Result<Option<String>, WorktreeError> {
    let spec = format!("{reference}^{{commit}}");
    let output = run(
        git,
        Run::read(
            &plan.repo,
            "rev-parse",
            &[os("rev-parse"), os("--verify"), os("--quiet"), os(&spec)],
        ),
    )
    .await?;
    Ok(output
        .success()
        .then(|| first_line(&output.stdout).to_owned())
        .filter(|sha| !sha.is_empty()))
}

/// Tells if the local branch exists.
async fn branch_exists(git: &Git, plan: &WorktreePlan) -> Result<bool, WorktreeError> {
    let reference = format!("refs/heads/{}", plan.branch);
    let output = run(
        git,
        Run::read(
            &plan.repo,
            "show-ref",
            &[
                os("show-ref"),
                os("--verify"),
                os("--quiet"),
                os(&reference),
            ],
        ),
    )
    .await?;
    match output.exit.code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(output.error("show-ref")),
    }
}

/// Removes the entry of the plan path only: `git worktree remove` accepts
/// an entry whose folder is gone. Other entries of the repository stay.
async fn remove_entry(
    git: &Git,
    repo: &Repo,
    plan: &WorktreePlan,
    force: bool,
) -> Result<(), WorktreeError> {
    let path = repo.path.as_os_str();
    let args: &[&OsStr] = if force {
        &[os("worktree"), os("remove"), os("--force"), path]
    } else {
        &[os("worktree"), os("remove"), path]
    };
    run_ok(git, Run::write(&plan.repo, "worktree remove", args)).await?;
    Ok(())
}

/// One lock for each process: two `ensure` calls at the same time on one
/// repository add one line.
static EXCLUDE_LOCK: Mutex<()> = Mutex::new(());

/// Adds the line [`EXCLUDE_LINE`] to `<common dir>/info/exclude` when no
/// line of the file has it. The file is only appended to.
pub(super) fn add_exclude_line(common_dir: &Path) -> std::io::Result<bool> {
    let _guard = EXCLUDE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let info = common_dir.join("info");
    let file = info.join("exclude");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    if text.lines().any(|line| line.trim() == EXCLUDE_LINE) {
        return Ok(false);
    }
    std::fs::create_dir_all(&info)?;
    let mut addition = String::new();
    if !text.is_empty() && !text.ends_with('\n') {
        addition.push('\n');
    }
    addition.push_str(EXCLUDE_LINE);
    addition.push('\n');
    let mut handle = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)?;
    std::io::Write::write_all(&mut handle, addition.as_bytes())?;
    Ok(true)
}

/// Makes sure that the worktree of the plan exists on its branch
/// (`docs/design-m2.md`, section 9, "ensure", cases 1 to 5).
pub(super) async fn ensure(
    git: &Git,
    plan: &WorktreePlan,
    first_start: bool,
) -> Result<(), WorktreeError> {
    let repo = open_repo(git, plan).await?;
    // Before the first worktree folder exists, so that `git status` of the
    // main checkout never shows it.
    let common_dir = repo.common_dir.clone();
    let exclude_error = |message: String| WorktreeError::Git {
        step: "info/exclude",
        message,
    };
    tokio::task::spawn_blocking(move || add_exclude_line(&common_dir))
        .await
        .map_err(|error| exclude_error(error.to_string()))?
        .map_err(|error| exclude_error(error.to_string()))?;
    let (git, plan, owned) = (git.clone(), plan.clone(), repo.clone());
    locked(&repo, async move {
        ensure_locked(&git, &plan, &owned, first_start).await
    })
    .await
}

/// The steps of [`ensure`] on the worktree list. The caller holds the lock
/// of the repository.
async fn ensure_locked(
    git: &Git,
    plan: &WorktreePlan,
    repo: &Repo,
    first_start: bool,
) -> Result<(), WorktreeError> {
    let folder_exists = std::fs::symlink_metadata(&repo.path).is_ok();
    let entries = worktrees(git, plan).await?;
    let entry = entry_at(&entries, repo);
    if folder_exists {
        // Case 1: the worktree is on its branch, and the folder is that
        // worktree. Case 2: something else.
        let on_branch = entry.is_some_and(|entry| {
            !entry.prunable && entry.branch.as_deref() == Some(plan.branch.as_str())
        });
        return if on_branch && is_own_worktree(git, repo).await? {
            Ok(())
        } else {
            Err(WorktreeError::PathTaken(plan.path.clone()))
        };
    }
    let has_entry = entry.is_some();
    let mut exists = branch_exists(git, plan).await?;
    if exists && first_start {
        // Case 3, unless the branch is the rest of a first add that stopped
        // (issue #248).
        if !drop_stopped_add_branch(git, plan, repo, &entries).await? {
            return Err(WorktreeError::BranchExists(plan.branch.clone()));
        }
        exists = false;
    }
    // The user deleted the folder: git still lists it. Remove that entry
    // only.
    if has_entry {
        remove_entry(git, repo, plan, true).await?;
    }
    let path = repo.path.as_os_str();
    if exists {
        // Case 4: the branch exists with no worktree.
        run_ok(
            git,
            Run::add(
                &plan.repo,
                &[os("worktree"), os("add"), path, os(&plan.branch)],
            ),
        )
        .await?;
        tracing::debug!("a worktree is added on its branch");
        return Ok(());
    }
    // Case 5: a new branch from the base.
    let base_commit = base_commit(git, plan).await?;
    let added = run_ok(
        git,
        Run::add(
            &plan.repo,
            &[
                os("worktree"),
                os("add"),
                os("-b"),
                os(&plan.branch),
                path,
                os(&base_commit),
            ],
        ),
    )
    .await;
    if let Err(error) = added {
        undo_add(git, repo, plan, &base_commit).await;
        return Err(error);
    }
    tracing::debug!("a worktree is added on a new branch");
    Ok(())
}

/// The commit of the base of the plan: `rooms.base_branch`, or `HEAD`.
async fn base_commit(git: &Git, plan: &WorktreePlan) -> Result<String, WorktreeError> {
    let base = plan.base.as_deref().unwrap_or("HEAD");
    let commit = if base.starts_with('-') {
        None
    } else {
        commit_of(git, plan, base).await?
    };
    commit.ok_or_else(|| WorktreeError::Git {
        step: "worktree add",
        message: format!("the base {base} is not a commit"),
    })
}

/// A first start found the branch of the plan (issue #248). When it is the
/// rest of a first `git worktree add -b` that stopped (for example at an app
/// quit), this deletes it and returns `true`: no worktree other than the
/// stale entry of the plan path uses it, and it points at the base commit,
/// so it holds no commit of its own. Else it returns `false`, and the branch
/// stays (`BranchExists`). The caller holds the lock of the repository.
async fn drop_stopped_add_branch(
    git: &Git,
    plan: &WorktreePlan,
    repo: &Repo,
    entries: &[Entry],
) -> Result<bool, WorktreeError> {
    let wanted = real(&repo.path);
    let used = entries.iter().any(|entry| {
        entry.branch.as_deref() == Some(plan.branch.as_str())
            && entry.path != repo.path
            && real(&entry.path) != wanted
    });
    if used {
        return Ok(false);
    }
    let reference = format!("refs/heads/{}", plan.branch);
    let (Some(branch_commit), Ok(base_commit)) = (
        commit_of(git, plan, &reference).await?,
        base_commit(git, plan).await,
    ) else {
        return Ok(false);
    };
    if branch_commit != base_commit {
        return Ok(false);
    }
    let deleted = delete_branch_at(git, plan, &base_commit).await;
    if deleted {
        tracing::debug!("the branch of a first add that stopped is deleted");
    }
    Ok(deleted)
}

/// `git update-ref -d refs/heads/<branch> <commit>`: deletes the branch of
/// the plan only when it still points at `commit`. Returns `true` when the
/// branch is deleted. A failure is only logged.
async fn delete_branch_at(git: &Git, plan: &WorktreePlan, commit: &str) -> bool {
    let reference = format!("refs/heads/{}", plan.branch);
    match run(
        git,
        Run::write(
            &plan.repo,
            "update-ref",
            &[os("update-ref"), os("-d"), os(&reference), os(commit)],
        ),
    )
    .await
    {
        Ok(output) if output.success() => true,
        Ok(output) => {
            tracing::debug!(error = %output.error("update-ref"), "the branch stays");
            false
        }
        Err(error) => {
            tracing::debug!(%error, "the branch stays");
            false
        }
    }
}

/// After a failed or stopped `worktree add -b`: git makes the branch before
/// the checkout and keeps it. This removes the entry of the plan path, if
/// git left one, and deletes the branch when no worktree uses it and it
/// still points at the base commit. Then a retry on a first start does not
/// give `BranchExists`. Each failure here is only logged. The caller holds
/// the lock of the repository.
async fn undo_add(git: &Git, repo: &Repo, plan: &WorktreePlan, base_commit: &str) {
    let entries = match worktrees(git, plan).await {
        Ok(entries) => entries,
        Err(error) => {
            tracing::debug!(%error, "cannot list the worktrees after a failed add");
            return;
        }
    };
    let wanted = real(&repo.path);
    let (own, others): (Vec<Entry>, Vec<Entry>) = entries
        .into_iter()
        .partition(|entry| entry.path == repo.path || real(&entry.path) == wanted);
    // The path had no entry before the add, so an entry now is the
    // half-made worktree of this call.
    if !own.is_empty()
        && let Err(error) = remove_entry(git, repo, plan, true).await
    {
        tracing::debug!(%error, "cannot remove the half-made worktree");
        return;
    }
    if others
        .iter()
        .any(|entry| entry.branch.as_deref() == Some(plan.branch.as_str()))
    {
        // Another worktree uses the branch: keep it.
        return;
    }
    // The branch is deleted only when it still points at the base commit.
    if delete_branch_at(git, plan, base_commit).await {
        tracing::debug!("the branch of a failed add is deleted");
    }
}

/// The branch, the commits ahead of the base and the dirty flag of the
/// worktree of a plan. `member_id` is empty: the caller sets it.
pub(super) async fn status(
    git: &Git,
    plan: &WorktreePlan,
) -> Result<WorktreeStatus, WorktreeError> {
    let repo = open_repo(git, plan).await?;
    let exists = repo.path.is_dir() && {
        let (git, plan, owned) = (git.clone(), plan.clone(), repo.clone());
        locked(&repo, async move {
            let entries = worktrees(&git, &plan).await?;
            Ok(entry_at(&entries, &owned).is_some_and(|entry| !entry.prunable))
        })
        .await?
    };
    let ahead = if branch_exists(git, plan).await? {
        let base = plan.base.as_deref().unwrap_or("HEAD");
        let range = format!("{base}..{}", plan.branch);
        let output = run(
            git,
            Run::read(
                &plan.repo,
                "rev-list",
                &[os("rev-list"), os("--count"), os(&range), os("--")],
            ),
        )
        .await?;
        // A base that does not exist gives no count, not an error.
        output
            .success()
            .then(|| first_line(&output.stdout).parse::<u32>().ok())
            .flatten()
    } else {
        None
    };
    let dirty = if exists {
        Some(dirty(git, &repo.path).await?)
    } else {
        None
    };
    Ok(WorktreeStatus {
        member_id: MemberId::from(String::new()),
        path: plan.path.to_string_lossy().into_owned(),
        branch: plan.branch.clone(),
        exists,
        base: plan.base.clone(),
        ahead,
        dirty,
    })
}

/// Removes the worktree of a plan. The branch stays. A dirty worktree needs
/// `force`. A worktree that is gone is no error.
pub(super) async fn remove(
    git: &Git,
    plan: &WorktreePlan,
    force: bool,
) -> Result<(), WorktreeError> {
    let repo = open_repo(git, plan).await?;
    let (git, plan, owned) = (git.clone(), plan.clone(), repo.clone());
    locked(&repo, async move {
        remove_locked(&git, &plan, &owned, force).await
    })
    .await
}

/// The steps of [`remove`]. The caller holds the lock of the repository.
async fn remove_locked(
    git: &Git,
    plan: &WorktreePlan,
    repo: &Repo,
    force: bool,
) -> Result<(), WorktreeError> {
    let has_entry = entry_at(&worktrees(git, plan).await?, repo).is_some();
    let folder_exists = std::fs::symlink_metadata(&repo.path).is_ok();
    match (has_entry, folder_exists) {
        (false, false) => return Ok(()),
        // Never delete a folder that is not the worktree.
        (false, true) => return Err(WorktreeError::PathTaken(plan.path.clone())),
        (true, false) => return remove_entry(git, repo, plan, false).await,
        (true, true) => {
            if !is_own_worktree(git, repo).await? {
                return Err(WorktreeError::PathTaken(plan.path.clone()));
            }
        }
    }
    if !force && dirty(git, &repo.path).await? {
        return Err(WorktreeError::Dirty);
    }
    remove_entry(git, repo, plan, force).await?;
    // The folder of the room goes when it holds no other worktree.
    if let Some(room_dir) = repo.path.parent() {
        let _ = std::fs::remove_dir(room_dir);
    }
    tracing::debug!("a worktree is removed");
    Ok(())
}
