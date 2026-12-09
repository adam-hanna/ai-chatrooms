//! The git runs of the worktree manager (`docs/design-m2.md`, section 9).
//!
//! Each run is a recorded child of the spawner (owner [`GIT_OWNER`]), in `/`,
//! with `-C <folder>`, the agent environment, `GIT_TERMINAL_PROMPT=0` and a
//! time limit: [`ADD_LIMIT`] for `worktree add`, [`RUN_LIMIT`] for each other
//! run. git output goes only to the error texts and to debug logs.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::AsyncReadExt;

use super::{GIT_OWNER, Git, WorktreeError, WorktreePlan};
use crate::model::{MemberId, RepoInfo, WorktreeStatus};
use crate::process::launcher::PIPE_GRACE;
use crate::process::platform;
use crate::process::{ChildControl, ChildSpec, ExitInfo, GracefulSignal, ManagedChild};

/// The time limit of `git worktree add`.
pub(super) const ADD_LIMIT: Duration = Duration::from_secs(30);

/// The time limit of each other git run.
pub(super) const RUN_LIMIT: Duration = Duration::from_secs(10);

/// The git of the system when the `PATH` of the agents has none.
const SYSTEM_GIT: &str = "/usr/bin/git";

/// The line of `<git dir>/info/exclude` that hides the folder of the app
/// (decision 2, section 15).
pub(super) const EXCLUDE_LINE: &str = "/.aichatrooms/";

/// The maximum bytes of stdout and of stderr of one run.
const MAX_OUTPUT: usize = 4 * 1024 * 1024;

/// The maximum characters of git output in an error text.
const MAX_MESSAGE: usize = 400;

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
    limit: Duration,
    /// `GIT_OPTIONAL_LOCKS=0`: a read that does not refresh the index.
    read_only: bool,
}

impl<'a> Run<'a> {
    fn new(dir: &'a Path, step: &'static str, args: &[&OsStr]) -> Self {
        Self {
            dir,
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            step,
            limit: RUN_LIMIT,
            read_only: false,
        }
    }

    fn limit(mut self, limit: Duration) -> Self {
        self.limit = limit;
        self
    }

    fn read_only(mut self) -> Self {
        self.read_only = true;
        self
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
    let outcome = tokio::time::timeout(run.limit, collect(reads, &mut control)).await;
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
            let exit = control.stop(Duration::ZERO).await;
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

/// The git state of a folder. It never fails: a failure is in
/// [`RepoInfo::error`].
pub(super) async fn inspect(git: &Git, path: &Path) -> RepoInfo {
    let shown = path.to_string_lossy().into_owned();
    let toplevel = match run(
        git,
        Run::new(path, "rev-parse", &[os("rev-parse"), os("--show-toplevel")]),
    )
    .await
    {
        Ok(output) if output.success() => first_line(&output.stdout).to_owned(),
        Ok(output) => {
            return RepoInfo::not_a_repo(shown, Some(output.error("rev-parse").to_string()));
        }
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
        Run::new(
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
        Run::new(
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
/// files. The run takes no optional lock.
async fn dirty(git: &Git, dir: &Path) -> Result<bool, WorktreeError> {
    let output = run_ok(
        git,
        Run::new(dir, "status", &[os("status"), os("--porcelain")]).read_only(),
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
                branch: None,
            });
        } else if let Some(branch) = line.strip_prefix("branch ")
            && let Some(entry) = current.as_mut()
        {
            let branch = branch.strip_prefix("refs/heads/").unwrap_or(branch);
            entry.branch = Some(branch.to_owned());
        }
    }
    entries.extend(current);
    entries
}

/// The repository of a plan: its common git directory, and the path of the
/// worktree with the real path of the repository. `NotARepo` when git does
/// not see a repository at `plan.repo`.
struct Repo {
    common_dir: PathBuf,
    /// The worktree path of the plan, with the real path of the repository,
    /// so that it compares with the paths that git prints.
    path: PathBuf,
}

async fn open_repo(git: &Git, plan: &WorktreePlan) -> Result<Repo, WorktreeError> {
    let output = run(
        git,
        Run::new(
            &plan.repo,
            "rev-parse",
            &[os("rev-parse"), os("--git-common-dir")],
        ),
    )
    .await?;
    if !output.success() {
        return match output.error("rev-parse") {
            WorktreeError::GitNotFound => Err(WorktreeError::GitNotFound),
            error => {
                tracing::debug!(%error, "the repository of a worktree is not a git repository");
                Err(WorktreeError::NotARepo(plan.repo.clone()))
            }
        };
    }
    let common_dir = PathBuf::from(first_line(&output.stdout));
    // A relative common directory is relative to the folder of `-C`.
    let common_dir = if common_dir.is_absolute() {
        common_dir
    } else {
        plan.repo.join(common_dir)
    };
    let path = match (
        std::fs::canonicalize(&plan.repo),
        plan.path.strip_prefix(&plan.repo),
    ) {
        (Ok(real), Ok(rest)) => real.join(rest),
        _ => plan.path.clone(),
    };
    Ok(Repo { common_dir, path })
}

/// The real path of `path` when it exists, else `path`.
fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The entry of `git worktree list` for the path of the plan, if any.
async fn entry_of(
    git: &Git,
    plan: &WorktreePlan,
    repo: &Repo,
) -> Result<Option<Entry>, WorktreeError> {
    let output = run_ok(
        git,
        Run::new(
            &plan.repo,
            "worktree list",
            &[os("worktree"), os("list"), os("--porcelain")],
        )
        .read_only(),
    )
    .await?;
    let wanted = real(&repo.path);
    Ok(parse_worktree_list(&output.stdout)
        .into_iter()
        .find(|entry| entry.path == repo.path || real(&entry.path) == wanted))
}

/// Tells if the local branch exists.
async fn branch_exists(git: &Git, plan: &WorktreePlan) -> Result<bool, WorktreeError> {
    let reference = format!("refs/heads/{}", plan.branch);
    let output = run(
        git,
        Run::new(
            &plan.repo,
            "show-ref",
            &[
                os("show-ref"),
                os("--verify"),
                os("--quiet"),
                os(&reference),
            ],
        )
        .read_only(),
    )
    .await?;
    match output.exit.code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(output.error("show-ref")),
    }
}

/// Adds the line [`EXCLUDE_LINE`] to `<common dir>/info/exclude` when no
/// line of the file has it.
pub(super) fn add_exclude_line(common_dir: &Path) -> std::io::Result<bool> {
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
    tokio::task::spawn_blocking(move || add_exclude_line(&common_dir))
        .await
        .map_err(|error| WorktreeError::Git {
            step: "info/exclude",
            message: error.to_string(),
        })?
        .map_err(|error| WorktreeError::Git {
            step: "info/exclude",
            message: error.to_string(),
        })?;
    let folder_exists = std::fs::symlink_metadata(&repo.path).is_ok();
    let entry = entry_of(git, plan, &repo).await?;
    if folder_exists {
        // Case 1: the worktree is on its branch. Case 2: something else.
        return match entry {
            Some(entry) if entry.branch.as_deref() == Some(plan.branch.as_str()) => Ok(()),
            _ => Err(WorktreeError::PathTaken(plan.path.clone())),
        };
    }
    let exists = branch_exists(git, plan).await?;
    if exists && first_start {
        // Case 3.
        return Err(WorktreeError::BranchExists(plan.branch.clone()));
    }
    // A folder that the user deleted leaves an entry: prune it first.
    if entry.is_some() || exists {
        run_ok(
            git,
            Run::new(&plan.repo, "worktree prune", &[os("worktree"), os("prune")]),
        )
        .await?;
    }
    let path = plan.path.as_os_str();
    let add = if exists {
        // Case 4: the branch exists with no worktree.
        Run::new(
            &plan.repo,
            "worktree add",
            &[os("worktree"), os("add"), path, os(&plan.branch)],
        )
    } else {
        // Case 5: a new branch from the base.
        let base = plan.base.as_deref().unwrap_or("HEAD");
        if base.starts_with('-') {
            return Err(WorktreeError::Git {
                step: "worktree add",
                message: format!("the base branch {base} is not a valid name"),
            });
        }
        Run::new(
            &plan.repo,
            "worktree add",
            &[
                os("worktree"),
                os("add"),
                os("-b"),
                os(&plan.branch),
                path,
                os(base),
            ],
        )
    };
    run_ok(git, add.limit(ADD_LIMIT)).await?;
    tracing::debug!("a worktree is added");
    Ok(())
}

/// The branch, the commits ahead of the base and the dirty flag of the
/// worktree of a plan. `member_id` is empty: the caller sets it.
pub(super) async fn status(
    git: &Git,
    plan: &WorktreePlan,
) -> Result<WorktreeStatus, WorktreeError> {
    let repo = open_repo(git, plan).await?;
    let exists = repo.path.is_dir() && entry_of(git, plan, &repo).await?.is_some();
    let ahead = if branch_exists(git, plan).await? {
        let base = plan.base.as_deref().unwrap_or("HEAD");
        let range = format!("{base}..{}", plan.branch);
        let output = run(
            git,
            Run::new(
                &plan.repo,
                "rev-list",
                &[os("rev-list"), os("--count"), os(&range), os("--")],
            )
            .read_only(),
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
        Some(dirty(git, &plan.path).await?)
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
    let entry = entry_of(git, plan, &repo).await?;
    let folder_exists = std::fs::symlink_metadata(&repo.path).is_ok();
    match (entry, folder_exists) {
        (None, false) => return Ok(()),
        // Never delete a folder that is not the worktree.
        (None, true) => return Err(WorktreeError::PathTaken(plan.path.clone())),
        (Some(_), false) => {
            run_ok(
                git,
                Run::new(&plan.repo, "worktree prune", &[os("worktree"), os("prune")]),
            )
            .await?;
            return Ok(());
        }
        (Some(_), true) => {}
    }
    if !force && dirty(git, &plan.path).await? {
        return Err(WorktreeError::Dirty);
    }
    let path = plan.path.as_os_str();
    let args: &[&OsStr] = if force {
        &[os("worktree"), os("remove"), os("--force"), path]
    } else {
        &[os("worktree"), os("remove"), path]
    };
    run_ok(git, Run::new(&plan.repo, "worktree remove", args)).await?;
    // The folder of the room goes when it holds no other worktree.
    if let Some(room_dir) = repo.path.parent() {
        let _ = std::fs::remove_dir(room_dir);
    }
    tracing::debug!("a worktree is removed");
    Ok(())
}
