//! The git runs of the worktree manager (`docs/design-m2.md`, section 9).
//!
//! Each run is a recorded child of the spawner (owner [`GIT_OWNER`]), in `/`,
//! with `-C <folder>`, the agent environment of `git_env` (`mod.rs`), the
//! fixed settings of [`command_args`], `GIT_TERMINAL_PROMPT=0` and a time
//! limit ([`Limits`]). Each run that only reads also gets
//! `GIT_OPTIONAL_LOCKS=0`. git output goes only to the error texts and to
//! debug logs.
//!
//! # The git calls of the app do not trust repository configuration
//!
//! Issue #360 (PRD 12; `docs/design-m4.md`, section 12.1). The app runs git
//! outside each sandbox, with the environment of the core. An agent can
//! write the files of its worktree, and the wizard can name a folder that
//! the user only unpacked. So no git run of the app runs a program or loads
//! code that the configuration of a repository or a worktree names. The one
//! exception: the content filters of the system and global files of the
//! user at `git worktree add`.
//!
//! [`command_args`] builds the arguments of each run, in one place:
//! `--no-pager`, the settings of [`FIXED_CONFIG`] and `core.hooksPath` as
//! `-c`, the settings of [`scan_config`] as `-c`, then the folder. A `-c` setting wins over each
//! configuration file, also over an `include` or `includeIf` file, and git
//! passes it on to each git process that it starts. [`FIXED_ENV`] goes into
//! the environment. `git_env` (`mod.rs`) removes each other `GIT_*`
//! variable and each relative folder of `PATH`.
//!
//! | Key or mechanism | Decision |
//! | --- | --- |
//! | `core.fsmonitor` | `-c core.fsmonitor=false` on each run. Also the global value of the user. |
//! | `core.hooksPath`, `<git dir>/hooks/` | `-c core.hooksPath=<path>` with the path of `platform::no_hooks_dir`, made for each run: git finds no hook there. Unix: `/dev/null`, which is no folder. Windows (issue #451): a new, empty, private folder of the run in the private folder `git-hooks` of the data directory, held open with no delete sharing during the run and removed after it. `/dev/null` is not used there: Git for Windows reads a path that starts with `/` below its own install folder (`<Git>/mingw64/dev/null`, git 2.31.1), which a program of the user can change in an install for one user. |
//! | `hook.<name>.command` (configured hooks, git 2.54 and later) | `core.hooksPath` does not stop them. [`scan_config`] lists each name, and the run gets `hook.<name>.enabled=false` and `hook.<name>.event=` (an empty value clears the events). Each run that can fire a hook (all but the ref reads) gets the scan. |
//! | `filter.<name>.clean`, `.smudge`, `.process` (with `.gitattributes` in the tree, `<git dir>/info/attributes`, `core.attributesFile`, `attr.tree`) | `status` can run a clean filter. [`scan_config`] gives each filter name `clean=`, `smudge=`, `process=` (empty: off) and `required=false`. Exception: at `git worktree add` a filter of the system or global file of the user stays ([`Filters::User`]), because the checkout needs it (git-lfs). A filter of the repository configuration stays off there too; [`status`] names each one that a file uses ([`unconverted_filters`]). With the clean filters off, a filtered file can differ with no change: [`dirty`] then gives "not known". |
//! | `diff.external`, `diff.<driver>.command`, `diff.<driver>.textconv`, `GIT_EXTERNAL_DIFF` | Not reachable: the app runs no diff, log or show. `status --porcelain` does not use a diff driver. The variable is removed. |
//! | `merge.<driver>.driver` | Not reachable: the app runs no merge. |
//! | Submodules and nested repositories (`submodule.*`, a gitlink in the index, a nested `.git`) | `status --ignore-submodules=dirty`: git runs no command in a submodule and reads only its `HEAD`; a changed gitlink still counts as dirty (`all` would hide a staged gitlink). `-c submodule.recurse=false`. A remove with no force refuses a worktree with a nested `.git` entry ([`WorktreeError::ChangesNotKnown`]). |
//! | The clean check of `git worktree remove` | With no `--force`, git starts its own `status` with the settings of the scan of the repository only. The app makes its own check and then always gives git `--force`. |
//! | The `.git` entry of an agent worktree | [`worktree_git_dir`] checks it before each run in the worktree: a regular file whose `gitdir:` is a folder of `<common dir>/worktrees/` that points back to it. Else the call fails with [`WorktreeError::UnsafeGitLink`]. The run then names that folder with `--git-dir` and `--work-tree`, so git never reads the `.git` entry. |
//! | A discovered bare repository | `-c safe.bareRepository=explicit`. |
//! | `safe.directory` | Not changed: it is a protection. The app does not widen it. |
//! | `core.sshCommand`, `GIT_SSH`, `GIT_SSH_COMMAND`, `core.gitProxy`, `remote.<name>.uploadpack`, `.receivepack`, `remote.<name>.vcs` and remote helpers, `protocol.*`, `url.*`, `http.*`, `extensions.partialClone` (a lazy fetch) | The app runs no fetch or push. `GIT_ALLOW_PROTOCOL=` (empty: git allows no transport, over each `protocol.<name>.allow`), `-c protocol.allow=never`, `GIT_NO_LAZY_FETCH=1` (git 2.45 and later; older git: the transport check stops it). The variables are removed. |
//! | `credential.helper`, `core.askPass`, `GIT_ASKPASS` | Only a transport asks for a credential (none runs). `-c credential.helper=` (an empty value clears the list), `GIT_TERMINAL_PROMPT=0`. The variable is removed. |
//! | `core.pager`, `pager.<command>`, `GIT_PAGER` | `--no-pager`; stdout is a pipe. The variable is removed. |
//! | `core.editor`, `sequence.editor`, `GIT_EDITOR`, `GIT_SEQUENCE_EDITOR` | Not reachable: no run of the app opens an editor. The variables are removed. |
//! | `gpg.program`, `gpg.<format>.program`, `commit.gpgSign` | Not reachable: the app signs and checks no commit or tag. |
//! | `alias.*` | Not reachable: each command of the app is a built-in command, and git never replaces a built-in command with an alias. |
//! | `gc.auto`, `maintenance.auto` | `-c gc.auto=0 -c maintenance.auto=false`, so that no run starts a background process. |
//! | `include.path`, `includeIf.*` | They only add configuration. Each `-c` setting above wins over it, and [`scan_config`] sees the included names. |
//! | `core.worktree`, `GIT_DIR`, `GIT_WORK_TREE` and the other repository variables | The variables are removed. `core.worktree` moves no code: each setting above also holds there. |
//! | `GIT_CONFIG_PARAMETERS`, `GIT_CONFIG_COUNT`, `GIT_EXEC_PATH`, `GIT_TRACE*`, each other `GIT_*` variable | Removed. Kept: `GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM`, `GIT_CONFIG_NOSYSTEM` (configuration files of the user, which the settings above override) and `GIT_CEILING_DIRECTORIES`. |
//! | The global configuration of the user | Read, so that `core.excludesFile`, `core.autocrlf` and the filters of the user keep their effect. No call needs it for its result, and each setting above wins over it. |
//! | A relative folder in `PATH` | Removed, so that git never finds a helper in the folder of the repository. |
//! | A value that starts with `-` | The base branch and each branch name are checked ([`checked_base`], `check_layout`). Each command that takes a ref, a branch or a path from the app gets `--end-of-options` before it, and `rev-list` also gets `--`. |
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

use std::collections::{BTreeMap, BTreeSet};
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

/// The line of `<git dir>/info/exclude` that hides the folder of the app
/// (decision 2, section 15).
pub(super) const EXCLUDE_LINE: &str = "/.aichatrooms/";

/// The maximum bytes of stdout and of stderr of one run.
const MAX_OUTPUT: usize = 4 * 1024 * 1024;

/// The maximum characters of git output in an error text.
const MAX_MESSAGE: usize = 400;

/// The maximum bytes of a `.git` file or a `gitdir` file of a worktree.
const MAX_GIT_LINK: usize = 4096;

/// The settings of each git run, as `-c <key>=<value>` (issue #360; the
/// table of the module documentation). Each run also gets
/// `core.hooksPath` ([`command_args`]).
const FIXED_CONFIG: &[(&str, &str)] = &[
    ("core.fsmonitor", "false"),
    ("credential.helper", ""),
    ("gc.auto", "0"),
    ("maintenance.auto", "false"),
    ("protocol.allow", "never"),
    ("safe.bareRepository", "explicit"),
    ("submodule.recurse", "false"),
];

/// The variables of each git run (issue #360). An empty
/// `GIT_ALLOW_PROTOCOL` allows no transport.
const FIXED_ENV: &[(&str, &str)] = &[
    ("GIT_ALLOW_PROTOCOL", ""),
    ("GIT_NO_LAZY_FETCH", "1"),
    ("GIT_TERMINAL_PROMPT", "0"),
];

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

/// Where a git run works.
#[derive(Debug, Clone, Copy)]
enum Place<'a> {
    /// `-C <folder>`: git finds the repository from the folder.
    Dir(&'a Path),
    /// An agent worktree that passed [`worktree_git_dir`]: `-C <work tree>`,
    /// `--git-dir=<git dir>` and `--work-tree=<work tree>`. git then never
    /// reads the `.git` entry of the worktree, which the agent can change at
    /// any time.
    Worktree {
        git_dir: &'a Path,
        work_tree: &'a Path,
    },
}

/// What a git run can do, and so which settings it gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Reads refs, configuration, attributes or the worktree list. It runs
    /// no filter and fires no hook: only [`FIXED_CONFIG`].
    Refs,
    /// Reads the files of a checkout (`status`): also no filter and no
    /// configured hook ([`scan_config`]).
    Content,
    /// Changes refs or the worktree list: also no filter and no configured
    /// hook.
    Write,
    /// `git worktree add`: no configured hook, and only the filters of the
    /// user ([`Filters::User`]).
    Add,
}

/// One git run: the place, the arguments and the step name of its errors.
struct Run<'a> {
    place: Place<'a>,
    args: Vec<OsString>,
    step: &'static str,
    kind: Kind,
}

impl<'a> Run<'a> {
    /// A run that reads refs only.
    fn read(dir: &'a Path, step: &'static str, args: &[&OsStr]) -> Self {
        Self {
            place: Place::Dir(dir),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            step,
            kind: Kind::Refs,
        }
    }

    /// A run that changes the repository.
    fn write(dir: &'a Path, step: &'static str, args: &[&OsStr]) -> Self {
        Self {
            kind: Kind::Write,
            ..Self::read(dir, step, args)
        }
    }

    /// `git worktree add`.
    fn add(dir: &'a Path, args: &[&OsStr]) -> Self {
        Self {
            kind: Kind::Add,
            ..Self::read(dir, "worktree add", args)
        }
    }

    /// `git status` of a checkout.
    fn status(place: Place<'a>) -> Self {
        Self {
            place,
            args: ["status", "--porcelain", "-z", "--ignore-submodules=dirty"]
                .into_iter()
                .map(OsString::from)
                .collect(),
            step: "status",
            kind: Kind::Content,
        }
    }

    /// A run that only reads: `GIT_OPTIONAL_LOCKS=0`.
    fn read_only(&self) -> bool {
        matches!(self.kind, Kind::Refs | Kind::Content)
    }
}

/// The arguments of each git run, in one place (issue #360): `--no-pager`,
/// [`FIXED_CONFIG`], `core.hooksPath=<hooks>` (issue #451: the path of
/// `platform::no_hooks_dir`) and `overrides` as `-c`, the place, then
/// `args`.
fn command_args(
    place: Place<'_>,
    hooks: &Path,
    overrides: &[String],
    args: Vec<OsString>,
) -> Vec<OsString> {
    let mut all = vec![OsString::from("--no-pager")];
    let mut hooks_setting = OsString::from("core.hooksPath=");
    hooks_setting.push(hooks);
    let settings = FIXED_CONFIG
        .iter()
        .map(|(key, value)| OsString::from(format!("{key}={value}")))
        .chain(std::iter::once(hooks_setting))
        .chain(overrides.iter().map(OsString::from));
    for setting in settings {
        all.push(OsString::from("-c"));
        all.push(setting);
    }
    match place {
        Place::Dir(dir) => {
            all.push(OsString::from("-C"));
            all.push(dir.as_os_str().to_owned());
        }
        Place::Worktree { git_dir, work_tree } => {
            all.push(OsString::from("-C"));
            all.push(work_tree.as_os_str().to_owned());
            let mut option = OsString::from("--git-dir=");
            option.push(git_dir);
            all.push(option);
            let mut option = OsString::from("--work-tree=");
            option.push(work_tree);
            all.push(option);
        }
    }
    all.extend(args);
    all
}

/// Which configured filters a run keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Filters {
    /// No filter runs: `status`, `git worktree remove`, `update-ref`.
    Off,
    /// `git worktree add`: the filters of the system and global files of the
    /// user stay (git-lfs). A filter that the configuration of the
    /// repository or of the worktree defines is off, because an agent with
    /// write access to the git folder could write it.
    User,
}

/// The settings that turn off each configured hook and the filters of
/// `filters`, from the output of `git config --null --name-only
/// --show-scope --list` (pairs of scope and name; [`scan_config`]). A name
/// that a `-c` setting cannot hold (with `=`, or bytes that are not UTF-8)
/// is an error: the run must not start.
pub(super) fn neutralize(listing: &str, filters: Filters) -> Result<Vec<String>, String> {
    let mut filter_names = BTreeSet::new();
    let mut hook_names = BTreeSet::new();
    let tokens: Vec<&str> = listing.split('\0').collect();
    for pair in tokens.chunks(2) {
        let [scope, key] = pair else {
            continue;
        };
        // git prints the section and the variable in lowercase, and the
        // subsection as it is.
        let Some((section, rest)) = key.split_once('.') else {
            continue;
        };
        let Some((name, variable)) = rest.rsplit_once('.') else {
            continue;
        };
        let user_scope = matches!(*scope, "system" | "global");
        match section {
            // At `git worktree add`, a name is off when the configuration of
            // the repository defines one of its programs (also when the
            // file of the user defines the same name): the same rule as
            // [`repository_filters`].
            "filter"
                if match filters {
                    Filters::Off => {
                        matches!(variable, "clean" | "smudge" | "process" | "required")
                    }
                    Filters::User => {
                        !user_scope && matches!(variable, "clean" | "smudge" | "process")
                    }
                } =>
            {
                filter_names.insert(name);
            }
            "hook" if matches!(variable, "command" | "event") => {
                hook_names.insert(name);
            }
            _ => {}
        }
    }
    let mut settings = Vec::new();
    for name in filter_names.iter().chain(&hook_names) {
        if name.contains(['=', '\u{FFFD}']) {
            return Err((*name).to_owned());
        }
    }
    for name in filter_names {
        for (variable, value) in [
            ("clean", ""),
            ("smudge", ""),
            ("process", ""),
            ("required", "false"),
        ] {
            settings.push(format!("filter.{name}.{variable}={value}"));
        }
    }
    for name in hook_names {
        settings.push(format!("hook.{name}.enabled=false"));
        settings.push(format!("hook.{name}.event="));
    }
    Ok(settings)
}

/// The names of the filter drivers that the configuration of the
/// repository or of the worktree defines (each scope other than `system`
/// and `global`), from the same listing as [`neutralize`]. At `git worktree
/// add` these filters are off ([`Filters::User`]).
pub(super) fn repository_filters(listing: &str) -> BTreeSet<String> {
    let tokens: Vec<&str> = listing.split('\0').collect();
    tokens
        .chunks(2)
        .filter_map(|pair| match pair {
            [scope, key] if !matches!(*scope, "system" | "global") => {
                let rest = key.strip_prefix("filter.")?;
                let (name, variable) = rest.rsplit_once('.')?;
                matches!(variable, "clean" | "smudge" | "process").then(|| name.to_owned())
            }
            _ => None,
        })
        .collect()
}

/// The answer of [`scan_config`].
struct Scan {
    /// The `-c` settings of [`neutralize`].
    overrides: Vec<String>,
    /// [`repository_filters`].
    repository_filters: BTreeSet<String>,
}

/// Lists the configuration of `place` (one `git config --list` with the
/// fixed settings) and returns the settings of [`neutralize`].
///
/// Limit: the scan and the command are two git runs, so they read the
/// configuration at two times. A filter or a hook that a writer adds
/// between them is not off. The files of the configuration of a worktree
/// are in the common git folder or are the files of the user; this design
/// rests on the rule that no agent can write the git folder of the
/// repository (`docs/design-m4.md`, section 12.1).
async fn scan_config(
    git: &Git,
    place: Place<'_>,
    step: &'static str,
    filters: Filters,
) -> Result<Scan, WorktreeError> {
    let scan = Run {
        place,
        args: ["config", "--null", "--name-only", "--show-scope", "--list"]
            .into_iter()
            .map(OsString::from)
            .collect(),
        step: "config",
        kind: Kind::Refs,
    };
    let output = run_with(git, scan, &[]).await?;
    if !output.success() {
        return Err(output.error("config"));
    }
    let overrides = neutralize(&output.stdout, filters).map_err(|name| WorktreeError::Git {
        step,
        message: format!(
            "the git configuration names a filter or a hook that the app cannot turn off: {name}"
        ),
    })?;
    Ok(Scan {
        overrides,
        repository_filters: repository_filters(&output.stdout),
    })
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
        .flat_map(|dir| {
            platform::executable_names("git")
                .into_iter()
                .map(move |name| dir.join(name))
        })
        .chain(std::iter::once(fallback.to_path_buf()))
        // A git of another path system (Cygwin, MSYS2) makes a worktree that
        // the CLI of an agent cannot open.
        .find(|candidate| {
            platform::is_executable_file(candidate) && platform::uses_system_paths(candidate)
        })
}

/// Runs git as a recorded child and collects its output. A run of a kind
/// other than [`Kind::Refs`] first gets the settings of [`scan_config`]. A
/// run that does not end in its time limit is stopped and gives
/// [`WorktreeError::Timeout`].
async fn run(git: &Git, run: Run<'_>) -> Result<Output, WorktreeError> {
    Ok(run_scanned(git, run).await?.0)
}

/// [`run`], and the names of [`repository_filters`] of its scan (empty for
/// a run of [`Kind::Refs`]).
async fn run_scanned(git: &Git, run: Run<'_>) -> Result<(Output, BTreeSet<String>), WorktreeError> {
    let scan = match run.kind {
        Kind::Refs => Scan {
            overrides: Vec::new(),
            repository_filters: BTreeSet::new(),
        },
        Kind::Add => scan_config(git, run.place, run.step, Filters::User).await?,
        Kind::Content | Kind::Write => scan_config(git, run.place, run.step, Filters::Off).await?,
    };
    let output = run_with(git, run, &scan.overrides).await?;
    Ok((output, scan.repository_filters))
}

/// [`run`] with the settings `overrides`.
async fn run_with(git: &Git, run: Run<'_>, overrides: &[String]) -> Result<Output, WorktreeError> {
    let program =
        find_git(git.env.get("PATH"), &platform::system_git()).ok_or(WorktreeError::GitNotFound)?;
    let (limit, grace) = if run.kind == Kind::Add {
        (git.limits.add, ADD_STOP_GRACE)
    } else {
        (git.limits.other, Duration::ZERO)
    };
    let read_only = run.read_only();
    // Issue #451: the folder lives until the end of this function, after the
    // end or the stop of git.
    let hooks = platform::no_hooks_dir(&git.hooks_dirs).map_err(|error| WorktreeError::Git {
        step: run.step,
        message: format!("cannot make the empty hooks folder of the run: {error}"),
    })?;
    let args = command_args(run.place, hooks.path(), overrides, run.args);
    let mut extra_env: Vec<(String, String)> = FIXED_ENV
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    if read_only {
        extra_env.push(("GIT_OPTIONAL_LOCKS".to_owned(), "0".to_owned()));
    }
    if run.kind == Kind::Add {
        // Issue #452: the lock reason of the add is the text of
        // [`ADD_LOCK_REASON`], not a translation of it.
        extra_env.push(("LC_ALL".to_owned(), "C".to_owned()));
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
    // git for Windows prints `/` between the parts. The parts, collected
    // again, give the path in the form of the system.
    Ok(Path::new(first_line(&output.stdout)).components().collect())
}

/// Tells if no folder is at `path`. A path that the app cannot read is not
/// missing, also when a network folder gives no answer in the time `limit`.
async fn is_missing(path: &Path, limit: Duration) -> bool {
    match tokio::time::timeout(limit, tokio::fs::metadata(path)).await {
        Ok(Ok(metadata)) => !metadata.is_dir(),
        Ok(Err(error)) => matches!(
            error.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        ),
        Err(_) => false,
    }
}

/// The git state of a folder. It never fails: a failure is in
/// [`RepoInfo::error`].
pub(super) async fn inspect(git: &Git, path: &Path) -> RepoInfo {
    let shown = path.to_string_lossy().into_owned();
    let toplevel = match toplevel(git, path).await {
        Ok(toplevel) => toplevel.to_string_lossy().into_owned(),
        Err(error) => {
            return RepoInfo {
                missing: is_missing(path, git.limits.other).await,
                ..RepoInfo::not_a_repo(shown, Some(error.to_string()))
            };
        }
    };
    let mut info = RepoInfo {
        path: shown,
        is_git: true,
        missing: false,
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
    let mut unknown = false;
    match dirty(git, Place::Dir(top)).await {
        Ok(Changes::Clean) => {}
        Ok(Changes::Changed) => info.dirty = true,
        Ok(Changes::Unknown) => unknown = true,
        Err(error) => errors.push(error),
    }
    info.error = errors.first().map(ToString::to_string);
    if unknown && info.error.is_none() {
        info.error = Some(UNKNOWN_CHANGES.to_owned());
    }
    info
}

/// The hint of `inspect` when the changes of the main checkout are not
/// known (issue #360).
pub(super) const UNKNOWN_CHANGES: &str = "The app cannot tell whether the files with a content \
     filter (for example Git LFS) have uncommitted changes: it runs no filter program.";

/// The answer of [`dirty`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Changes {
    Clean,
    /// A change that no content filter can explain.
    Changed,
    /// Only files with a `filter` attribute differ. With its clean filter
    /// off, git compares the file with the blob of the index, so such a
    /// file can differ with no change (issue #360).
    Unknown,
}

/// The most paths that one `check-attr` run gets.
const MAX_ATTR_BATCH: usize = 500;

/// The most bytes of the paths of one `check-attr` run, far below the
/// argument limit of each system.
const MAX_ATTR_BATCH_BYTES: usize = 64 * 1024;

/// The most paths that [`dirty`] checks in all. With more candidate paths
/// the answer is [`Changes::Changed`]: a path that is not checked never
/// gives "not known".
const MAX_ATTR_PATHS: usize = 10_000;

/// The batches of `check-attr`: at most [`MAX_ATTR_BATCH`] paths and
/// [`MAX_ATTR_BATCH_BYTES`] bytes each (a longer path goes alone).
pub(super) fn attr_batches<'p>(paths: &'p [&'p str]) -> Vec<&'p [&'p str]> {
    let mut batches = Vec::new();
    let mut start = 0;
    let mut bytes = 0;
    for (index, path) in paths.iter().enumerate() {
        let full = index - start >= MAX_ATTR_BATCH || bytes + path.len() > MAX_ATTR_BATCH_BYTES;
        if full && index > start {
            batches.push(&paths[start..index]);
            start = index;
            bytes = 0;
        }
        bytes += path.len() + 1;
    }
    if start < paths.len() {
        batches.push(&paths[start..]);
    }
    batches
}

/// The paths of the output of `git status --porcelain -z` that a clean
/// filter could explain: each one is changed only in the work tree (` M`).
/// `None` when an entry is a change that no filter explains: a staged
/// change, a new, deleted or untracked file, a rename, a type change.
pub(super) fn filter_candidates(output: &str) -> Option<Vec<&str>> {
    let mut paths = Vec::new();
    for entry in output.split('\0').filter(|token| !token.is_empty()) {
        let code = entry.get(..2)?;
        let path = entry.get(3..)?;
        if code != " M" || path.is_empty() {
            return None;
        }
        paths.push(path);
    }
    Some(paths)
}

/// The paths of the output of `git check-attr -z filter` whose `filter`
/// attribute has a value.
pub(super) fn filtered_paths(output: &str) -> BTreeSet<&str> {
    let tokens: Vec<&str> = output.split('\0').collect();
    tokens
        .chunks(3)
        .filter_map(|triple| match triple {
            [path, "filter", value] if !matches!(*value, "unspecified" | "unset") => Some(*path),
            _ => None,
        })
        .collect()
}

/// Tells if the checkout at `place` has uncommitted changes, also untracked
/// files. A submodule counts when its commit changed, not when its own files
/// changed: git runs no command in it ([`Run::status`]).
///
/// `status` runs with each clean filter off. When each changed path has a
/// `filter` attribute, the answer is [`Changes::Unknown`]: one more run,
/// `git check-attr`, reads the attributes and runs no program.
async fn dirty(git: &Git, place: Place<'_>) -> Result<Changes, WorktreeError> {
    Ok(dirty_scanned(git, place).await?.0)
}

/// [`dirty`], and the names of [`repository_filters`] of the scan of its
/// `status` run.
async fn dirty_scanned(
    git: &Git,
    place: Place<'_>,
) -> Result<(Changes, BTreeSet<String>), WorktreeError> {
    let (output, repository_filters) = run_scanned(git, Run::status(place)).await?;
    if !output.success() {
        return Err(output.error("status"));
    }
    if output.stdout.trim_matches('\0').trim().is_empty() {
        return Ok((Changes::Clean, repository_filters));
    }
    let Some(paths) = filter_candidates(&output.stdout) else {
        return Ok((Changes::Changed, repository_filters));
    };
    if paths.len() > MAX_ATTR_PATHS {
        return Ok((Changes::Changed, repository_filters));
    }
    for batch in attr_batches(&paths) {
        let mut args = vec![
            OsString::from("check-attr"),
            OsString::from("-z"),
            OsString::from("filter"),
            OsString::from("--"),
        ];
        args.extend(batch.iter().map(OsString::from));
        let attributes = run_ok(
            git,
            Run {
                place,
                args,
                step: "check-attr",
                kind: Kind::Refs,
            },
        )
        .await?;
        let filtered = filtered_paths(&attributes.stdout);
        if !batch.iter().all(|path| filtered.contains(path)) {
            return Ok((Changes::Changed, repository_filters));
        }
    }
    Ok((Changes::Unknown, repository_filters))
}

/// The most filter names that [`unconverted_filters`] checks.
const MAX_FILTER_NAMES: usize = 16;

/// The names of `names` (filters of the configuration of the repository)
/// that a file of the checkout at `place` uses: one
/// `git ls-files -z -- :(attr:filter=<name>)` for each name, which reads
/// the index and the attributes and runs no program. A name that git cannot
/// read in a pathspec, a failed run, and each name past
/// [`MAX_FILTER_NAMES`] count as used.
async fn unconverted_filters(
    git: &Git,
    place: Place<'_>,
    names: &BTreeSet<String>,
) -> Result<Vec<String>, WorktreeError> {
    let mut used = Vec::new();
    for (index, name) in names.iter().enumerate() {
        if index >= MAX_FILTER_NAMES {
            used.push(name.clone());
            continue;
        }
        let output = run(
            git,
            Run {
                place,
                args: vec![
                    OsString::from("ls-files"),
                    OsString::from("-z"),
                    OsString::from("--"),
                    OsString::from(format!(":(attr:filter={name})")),
                ],
                step: "ls-files",
                kind: Kind::Refs,
            },
        )
        .await;
        match output {
            Ok(output) if output.success() && output.stdout.is_empty() => {}
            Ok(_) | Err(WorktreeError::Git { .. }) => used.push(name.clone()),
            Err(error) => return Err(error),
        }
    }
    Ok(used)
}

/// The most entries that [`has_nested_git`] reads.
const MAX_WALK: usize = 200_000;

/// Tells if a folder below `root` has a `.git` entry: a nested repository
/// or a submodule. `git status` does not look into it, so its own changes
/// are not known. Symbolic links are not followed. A tree with more than
/// [`MAX_WALK`] entries, or a folder that cannot be read, counts as `true`.
fn has_nested_git(root: &Path) -> bool {
    let mut folders = vec![root.to_path_buf()];
    let mut seen = 0usize;
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            return true;
        };
        for entry in entries {
            seen += 1;
            if seen > MAX_WALK {
                return true;
            }
            let Ok(entry) = entry else {
                return true;
            };
            let is_root = folder == root;
            if entry.file_name() == ".git" {
                if is_root {
                    continue;
                }
                return true;
            }
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(entry.path());
            }
        }
    }
    false
}

/// One entry of `git worktree list --porcelain`.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) path: PathBuf,
    /// The short branch name. `None` for a detached HEAD or a bare entry.
    pub(super) branch: Option<String>,
    /// git sees that the folder of the entry is gone.
    pub(super) prunable: bool,
    /// The reason of the lock of the entry (`git worktree lock`), empty for
    /// a lock with no reason. `None` for an entry with no lock.
    pub(super) locked: Option<String>,
}

/// The reason of the lock that `git worktree add` itself puts on the
/// worktree that it makes, and removes at its end (git 2.17 and later). An
/// entry with this lock is an add that did not end. git writes the reason
/// as a message of its language (`_("initializing")` in
/// `builtin/worktree.c`), so the add run gets `LC_ALL=C` ([`run_with`]):
/// then the reason is this text in each language of the user (issue #452).
/// Each run of [`Kind::Add`] gets it, also the add of a branch that exists:
/// the setting changes only the language and the character set of the
/// messages of git and of the filter programs of the user at the add (for
/// example git-lfs). The paths are bytes for git on Unix and UTF-8 for Git
/// for Windows in each locale. The effect: an error of the add is in
/// English.
const ADD_LOCK_REASON: &str = "initializing";

/// The lock file of an admin folder of a worktree
/// (`<common dir>/worktrees/<id>/locked`). It holds the reason of the lock.
const LOCK_FILE: &str = "locked";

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
            } else if line == "locked" {
                entry.locked = Some(String::new());
            } else if let Some(reason) = line.strip_prefix("locked ") {
                entry.locked = Some(reason.to_owned());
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
    crate::process::platform::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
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
    if !is_app_branch(&plan.branch) {
        return Err(WorktreeError::Git {
            step: "plan",
            message: format!("{} is not a branch of the app", plan.branch),
        });
    }
    Ok(folder)
}

/// Tells if `branch` is a branch name of the app: `aichatrooms/`, then
/// parts of ASCII letters, digits, `-`, `_` and `.`, with no part that
/// starts with `-` or `.` and no `..` (issue #360). Each branch that
/// `plan::plan` makes passes.
pub(super) fn is_app_branch(branch: &str) -> bool {
    let Some(rest) = branch
        .strip_prefix(BRANCH_PREFIX)
        .and_then(|rest| rest.strip_prefix('/'))
    else {
        return false;
    };
    !rest.contains("..")
        && !rest.ends_with(".lock")
        && rest.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with(['-', '.'])
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
}

/// The base of a room as git gets it, or `None` when git could read it as
/// an option or as more than one revision (F11 of the review of #333): an
/// empty value, a value that starts with `-`, `..`, a space or a control
/// character. Other revision text (`main~2`, a commit ID) stays valid.
pub(super) fn checked_base(base: &str) -> Option<&str> {
    let valid = !base.is_empty()
        && !base.starts_with('-')
        && !base.contains("..")
        && !base.chars().any(|c| c.is_whitespace() || c.is_control());
    valid.then_some(base)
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
    let real_repo = crate::process::platform::canonicalize(&plan.repo).map_err(|_| not_a_repo())?;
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

/// Why the `.git` entry of a worktree folder is not the link of git.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GitLink {
    /// No `.git` entry: a plain folder.
    Missing,
    /// A `.git` entry that is not the link file that git made for this
    /// worktree. The text completes "<path> has ...".
    Unsafe(&'static str),
}

impl GitLink {
    /// The error of a call: `Missing` is [`WorktreeError::PathTaken`].
    fn error(self, path: &Path) -> WorktreeError {
        match self {
            Self::Missing => WorktreeError::PathTaken(path.to_path_buf()),
            Self::Unsafe(reason) => WorktreeError::UnsafeGitLink {
                path: path.to_path_buf(),
                reason,
            },
        }
    }
}

/// The path of a `gitdir:` link file: `gitdir: <path>` and one line end. A
/// relative path is relative to `base` (git 2.48 and later can write
/// relative paths).
fn parse_link(bytes: &[u8], prefix: &[u8], base: &Path) -> Option<PathBuf> {
    let rest = bytes.strip_prefix(prefix)?;
    let rest = rest.strip_suffix(b"\n").unwrap_or(rest);
    let rest = rest.strip_suffix(b"\r").unwrap_or(rest);
    if rest.is_empty() || rest.contains(&b'\n') || rest.contains(&0) {
        return None;
    }
    let path = PathBuf::from(platform::os_string_from_bytes(rest.to_vec()));
    Some(if path.is_absolute() {
        path
    } else {
        base.join(path)
    })
}

/// Checks the `.git` entry of the worktree folder of `repo` before a git
/// run in it (issue #360) and returns the git folder of the worktree.
///
/// The entry must be a regular file (not a folder, not a symbolic link)
/// whose `gitdir:` names a folder of `<common dir>/worktrees/`, and the
/// `gitdir` file of that folder must name this `.git` file. An agent can
/// replace the entry with a git folder of its own, with a configuration
/// that runs a program. The caller then names the returned folder with
/// `--git-dir` ([`Place::Worktree`]), so a change of the entry after this
/// check has no effect on git.
fn worktree_git_dir(repo: &Repo) -> Result<PathBuf, GitLink> {
    let dot_git = repo.path.join(".git");
    let meta = match std::fs::symlink_metadata(&dot_git) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(GitLink::Missing);
        }
        Err(_) => return Err(GitLink::Unsafe("a .git entry that the app cannot read")),
    };
    let kind = meta.file_type();
    if kind.is_symlink() {
        return Err(GitLink::Unsafe(
            "a symbolic link at .git in place of the link file of git",
        ));
    }
    if kind.is_dir() {
        return Err(GitLink::Unsafe(
            "a .git folder in place of the link file of git",
        ));
    }
    if !kind.is_file() {
        return Err(GitLink::Unsafe("a .git entry that is not a file"));
    }
    let elsewhere = GitLink::Unsafe("a .git file that does not point to its own git folder");
    let bytes = platform::read_regular_file(&dot_git, MAX_GIT_LINK)
        .map_err(|_| GitLink::Unsafe("a .git file that the app cannot read"))?;
    let target = parse_link(&bytes, b"gitdir: ", &repo.path).ok_or(elsewhere)?;
    let git_dir = crate::process::platform::canonicalize(&target).map_err(|_| elsewhere)?;
    let worktrees = crate::process::platform::canonicalize(repo.common_dir.join(WORKTREES_DIR))
        .map_err(|_| elsewhere)?;
    if git_dir.parent() != Some(worktrees.as_path()) {
        return Err(elsewhere);
    }
    // The `gitdir` file is in the common git folder, which no agent can
    // write (PRD 6.4). It names the `.git` file of its worktree.
    let back = platform::read_regular_file(&git_dir.join("gitdir"), MAX_GIT_LINK)
        .ok()
        .and_then(|bytes| parse_link(&bytes, b"", &git_dir))
        .ok_or(elsewhere)?;
    let own = crate::process::platform::canonicalize(&dot_git).map_err(|_| elsewhere)?;
    if crate::process::platform::canonicalize(back).ok() != Some(own) {
        return Err(elsewhere);
    }
    Ok(git_dir)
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
            &[
                os("rev-parse"),
                os("--verify"),
                os("--quiet"),
                os("--end-of-options"),
                os(&spec),
            ],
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
                os("--end-of-options"),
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
        &[
            os("worktree"),
            os("remove"),
            os("--force"),
            os("--end-of-options"),
            path,
        ]
    } else {
        &[os("worktree"), os("remove"), os("--end-of-options"), path]
    };
    run_ok(git, Run::write(&plan.repo, "worktree remove", args)).await?;
    Ok(())
}

/// Removes the entry of the plan path also when it has a lock: `git worktree
/// remove --force --force`. Only [`undo_add`] calls it, and only for an
/// entry with the lock of an add ([`ADD_LOCK_REASON`]). A git that the stop
/// ended with no time to clean up (each stop on Windows, a kill after the
/// graceful wait on Unix) leaves its half-made worktree with that lock, and
/// one `--force` refuses a locked worktree. A lock of the user has another
/// reason, and this function never removes it.
async fn remove_locked_entry(
    git: &Git,
    repo: &Repo,
    plan: &WorktreePlan,
) -> Result<(), WorktreeError> {
    let args: &[&OsStr] = &[
        os("worktree"),
        os("remove"),
        os("--force"),
        os("--force"),
        os("--end-of-options"),
        repo.path.as_os_str(),
    ];
    run_ok(git, Run::write(&plan.repo, "worktree remove", args)).await?;
    Ok(())
}

/// Removes the lock file of the branch of the plan
/// (`<common dir>/refs/heads/<branch>.lock`) that the stopped git of an add
/// left. With the lock file, git cannot delete or make the branch, and no
/// git removes a lock that it did not make.
///
/// The lock of the repository of the app does not stop a git of the user or
/// of an agent in the same repository, so the file is removed only when
/// each fact says that it is the lock of the stopped add:
///
/// - [`undo_add`] calls it only after the app stopped the git run of the add
///   at its time limit. A git that ends itself removes its own locks.
/// - The add made the branch: the branch did not exist before the add, and
///   no other worktree uses it ([`undo_add`] checks that first).
/// - The lock file is not older than the start of the add. An older file is
///   the lock of another git: the add would have failed on it at once.
///
/// A git that the stop ended with no time to clean up exists on each system
/// (each stop on Windows, a kill after the graceful wait on Unix).
fn remove_own_branch_lock(repo: &Repo, plan: &WorktreePlan, started: std::time::SystemTime) {
    let mut lock = repo.common_dir.join("refs").join("heads");
    lock.extend(plan.branch.split('/'));
    let mut name = lock.into_os_string();
    name.push(".lock");
    let lock = PathBuf::from(name);
    let made = match std::fs::symlink_metadata(&lock).and_then(|meta| {
        if meta.is_file() {
            meta.modified()
        } else {
            Err(std::io::Error::other("not a file"))
        }
    }) {
        Ok(made) => made,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            tracing::debug!(%error, "the lock of the branch of a stopped add stays");
            return;
        }
    };
    if made < started {
        tracing::debug!("a lock of the branch is older than the add: it stays");
        return;
    }
    match std::fs::remove_file(&lock) {
        Ok(()) => tracing::debug!("the lock of the branch of a stopped add is removed"),
        Err(error) => tracing::debug!(%error, "the lock of the branch of a stopped add stays"),
    }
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
    // The last part of the path is the name of the agent.
    if let Some(name) = plan.path.file_name().and_then(|name| name.to_str())
        && platform::is_reserved_file_name(name)
    {
        return Err(WorktreeError::ReservedName(name.to_owned()));
    }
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
        if !on_branch {
            return Err(WorktreeError::PathTaken(plan.path.clone()));
        }
        return worktree_git_dir(repo)
            .map(|_| ())
            .map_err(|link| link.error(&plan.path));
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
                &[
                    os("worktree"),
                    os("add"),
                    os("--end-of-options"),
                    path,
                    os(&plan.branch),
                ],
            ),
        )
        .await?;
        tracing::debug!("a worktree is added on its branch");
        return Ok(());
    }
    // Case 5: a new branch from the base.
    let base_commit = base_commit(git, plan).await?;
    let started = std::time::SystemTime::now();
    let added = run_ok(
        git,
        Run::add(
            &plan.repo,
            &[
                os("worktree"),
                os("add"),
                os("-b"),
                os(&plan.branch),
                os("--end-of-options"),
                path,
                os(&base_commit),
            ],
        ),
    )
    .await;
    if let Err(error) = added {
        // Only a run that the app stopped itself can leave a lock of its
        // own: a git that ends itself removes its locks.
        let stopped = matches!(error, WorktreeError::Timeout(_)).then_some(started);
        undo_add(git, repo, plan, &base_commit, stopped).await;
        return Err(error);
    }
    tracing::debug!("a worktree is added on a new branch");
    Ok(())
}

/// The commit of the base of the plan: `rooms.base_branch`, or `HEAD`.
async fn base_commit(git: &Git, plan: &WorktreePlan) -> Result<String, WorktreeError> {
    let base = plan.base.as_deref().unwrap_or("HEAD");
    let commit = match checked_base(base) {
        Some(base) => commit_of(git, plan, base).await?,
        None => None,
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
            &[
                os("update-ref"),
                os("-d"),
                os("--end-of-options"),
                os(&reference),
                os(commit),
            ],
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
/// the lock of the repository. `stopped` is the start time of the add when
/// the app stopped that git run at its time limit, else `None`.
async fn undo_add(
    git: &Git,
    repo: &Repo,
    plan: &WorktreePlan,
    base_commit: &str,
    stopped: Option<std::time::SystemTime>,
) {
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
    if let Some(entry) = own.first() {
        // git itself locks the worktree of an add that runs. The lock stays
        // only when that git ended with no time to clean up. Each other
        // lock is a lock of the user: one `--force` does not remove it.
        // Issue #452: a git before 2.31 prints no `locked` line, so with no
        // such line the lock file of the entry gives the reason.
        let half_made = match entry.locked.as_deref() {
            Some(reason) => reason == ADD_LOCK_REASON,
            None => lock_file_reason(repo).as_deref() == Some(ADD_LOCK_REASON),
        };
        let removed = if half_made {
            remove_locked_entry(git, repo, plan).await
        } else {
            remove_entry(git, repo, plan, true).await
        };
        if let Err(error) = removed {
            tracing::debug!(%error, half_made, "cannot remove the half-made worktree");
            return;
        }
    }
    if others
        .iter()
        .any(|entry| entry.branch.as_deref() == Some(plan.branch.as_str()))
    {
        // Another worktree uses the branch: keep it.
        return;
    }
    if let Some(started) = stopped {
        remove_own_branch_lock(repo, plan, started);
    }
    // The branch is deleted only when it still points at the base commit.
    if delete_branch_at(git, plan, base_commit).await {
        tracing::debug!("the branch of a failed add is deleted");
    }
}

/// The reason in the lock file of the admin folder of the worktree at the
/// path of the plan (issue #452), with no line end at its end. `None` when
/// no admin folder names that path, or when that folder has no lock file.
///
/// A git before 2.31 prints no `locked` line in `git worktree list
/// --porcelain`, so [`undo_add`] reads the file that git reads. An admin
/// folder names its worktree in its `gitdir` file (`<worktree>/.git`). The
/// common git folder is not in the worktree of an agent. A folder or a file
/// that is a link is skipped, and each file is read with a size limit. A
/// wrong match can only give the reason of another lock: the caller then
/// removes nothing that has a lock of the user.
fn lock_file_reason(repo: &Repo) -> Option<String> {
    let wanted = real(&repo.path);
    let folders = std::fs::read_dir(repo.common_dir.join(WORKTREES_DIR)).ok()?;
    for item in folders.flatten() {
        if !item.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let folder = item.path();
        let Some(dot_git) = platform::read_regular_file(&folder.join("gitdir"), MAX_GIT_LINK)
            .ok()
            .and_then(|bytes| parse_link(&bytes, b"", &folder))
        else {
            continue;
        };
        let Some(path) = dot_git.parent() else {
            continue;
        };
        if path != repo.path && real(path) != wanted {
            continue;
        }
        let bytes = platform::read_regular_file(&folder.join(LOCK_FILE), MAX_GIT_LINK).ok()?;
        let text = String::from_utf8_lossy(&bytes);
        return Some(text.trim_end_matches(['\n', '\r']).to_owned());
    }
    None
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
    let base = checked_base(plan.base.as_deref().unwrap_or("HEAD"));
    let ahead = match base {
        // F11 of the review of #333: a base that is not a valid name gives
        // no count and runs no git command.
        Some(base) if branch_exists(git, plan).await? => {
            let range = format!("{base}..{}", plan.branch);
            let output = run(
                git,
                Run::read(
                    &plan.repo,
                    "rev-list",
                    &[
                        os("rev-list"),
                        os("--count"),
                        os("--end-of-options"),
                        os(&range),
                        os("--"),
                    ],
                ),
            )
            .await?;
            // A base that does not exist gives no count, not an error.
            output
                .success()
                .then(|| first_line(&output.stdout).parse::<u32>().ok())
                .flatten()
        }
        _ => None,
    };
    let (dirty, unconverted) = if exists {
        let git_dir = worktree_git_dir(&repo).map_err(|link| link.error(&plan.path))?;
        let place = Place::Worktree {
            git_dir: &git_dir,
            work_tree: &repo.path,
        };
        let (changes, repository_filters) = dirty_scanned(git, place).await?;
        let dirty = match changes {
            Changes::Clean => Some(false),
            Changes::Changed => Some(true),
            // Issue #360: not known (`docs/design-m4.md`, section 12.1).
            Changes::Unknown => None,
        };
        let unconverted = unconverted_filters(git, place, &repository_filters).await?;
        (dirty, unconverted)
    } else {
        (None, Vec::new())
    };
    Ok(WorktreeStatus {
        member_id: MemberId::from(String::new()),
        path: plan.path.to_string_lossy().into_owned(),
        branch: plan.branch.clone(),
        exists,
        base: plan.base.clone(),
        ahead,
        dirty,
        unconverted_filters: unconverted,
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
        (true, true) => {}
    }
    let git_dir = worktree_git_dir(repo).map_err(|link| link.error(&plan.path))?;
    let place = Place::Worktree {
        git_dir: &git_dir,
        work_tree: &repo.path,
    };
    if !force {
        // The clean check of the app. git then gets `--force`, so that it
        // starts no `status` of its own, which would run with the settings
        // of the repository only (issue #360).
        match dirty(git, place).await? {
            Changes::Changed => return Err(WorktreeError::Dirty),
            Changes::Unknown => return Err(WorktreeError::ChangesNotKnown),
            Changes::Clean => {}
        }
        let root = repo.path.clone();
        let nested = tokio::task::spawn_blocking(move || has_nested_git(&root))
            .await
            .unwrap_or(true);
        if nested {
            return Err(WorktreeError::ChangesNotKnown);
        }
    }
    remove_entry(git, repo, plan, true).await?;
    // The folder of the room goes when it holds no other worktree.
    if let Some(room_dir) = repo.path.parent() {
        let _ = std::fs::remove_dir(room_dir);
    }
    tracing::debug!("a worktree is removed");
    Ok(())
}

/// Tests: runs `args` in `dir` through [`run`] (with the scan of a run that
/// changes the repository), so that a test can show that the settings of
/// each run also stop a command that the app does not use. Returns the exit
/// code and the error output.
#[cfg(test)]
pub(super) async fn run_any(
    git: &Git,
    dir: &Path,
    args: &[&str],
) -> Result<(Option<i32>, String), WorktreeError> {
    let args: Vec<&OsStr> = args.iter().map(|arg| os(arg)).collect();
    let output = run(git, Run::write(dir, "test", &args)).await?;
    Ok((output.exit.code, output.stderr))
}
