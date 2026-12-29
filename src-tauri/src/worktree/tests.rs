//! Tests of the worktree manager (issue #216). Each test makes throwaway git
//! repositories in a temporary folder, with a throwaway `HOME`,
//! `GIT_CONFIG_NOSYSTEM=1` and an empty `GIT_CONFIG_GLOBAL`, so that the git
//! configuration of the user has no effect. `GIT_CEILING_DIRECTORIES` stops
//! git at the temporary folder, so that a `TMPDIR` inside a repository never
//! makes a test use that repository.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::git::{self, EXCLUDE_LINE, add_exclude_line, find_git, parse_worktree_list};
use super::*;
use crate::model::RoomId;
use crate::process::ProcessManager;
use crate::process::platform;
use crate::store::{DATABASE_FILE, Store};

/// A UUID v7 room ID.
const ROOM_ID: &str = "019b0a3e-7c1d-7f00-8a2b-4c5d6e7f8a9b";

/// A git runner with `vars` and `extra`. With `first_dir`, that folder comes
/// first in its `PATH`.
fn runner(
    vars: &BTreeMap<OsString, OsString>,
    manager: &Arc<ProcessManager>,
    extra: &[(&str, &str)],
    first_dir: Option<&Path>,
) -> Git {
    let mut vars = vars.clone();
    for (name, value) in extra {
        vars.insert(name.into(), value.into());
    }
    if let Some(first) = first_dir {
        let path = vars.get(OsStr::new("PATH")).cloned().unwrap_or_default();
        let dirs = std::iter::once(first.to_path_buf()).chain(std::env::split_paths(&path));
        vars.insert("PATH".into(), std::env::join_paths(dirs).unwrap());
    }
    Git::new(
        Arc::new(AgentEnv::from_vars(vars)),
        Arc::clone(manager) as Arc<dyn ProcessSpawner>,
    )
}

struct Fixture {
    _dir: tempfile::TempDir,
    /// The real path of the temporary folder.
    root: PathBuf,
    vars: BTreeMap<OsString, OsString>,
    store: Store,
    manager: Arc<ProcessManager>,
    git: Git,
}

impl Fixture {
    async fn new() -> Self {
        Self::with_vars(&[]).await
    }

    /// A fixture whose git runner also gets these variables.
    async fn with_vars(extra: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::process::platform::canonicalize(dir.path()).unwrap();
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let global = root.join("gitconfig");
        std::fs::write(&global, "").unwrap();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let vars: BTreeMap<OsString, OsString> = [
            ("PATH", path),
            ("HOME", home.into_os_string()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_CONFIG_GLOBAL", global.into_os_string()),
            ("GIT_CEILING_DIRECTORIES", root.clone().into_os_string()),
            ("GIT_AUTHOR_NAME", "Test".into()),
            ("GIT_AUTHOR_EMAIL", "test@example.invalid".into()),
            ("GIT_COMMITTER_NAME", "Test".into()),
            ("GIT_COMMITTER_EMAIL", "test@example.invalid".into()),
        ]
        .into_iter()
        .map(|(name, value)| (OsString::from(name), value))
        .collect();
        let mut vars = vars;
        if !platform::UNIX_PATHS {
            // A `git` script of a test runs with the shell of Git for
            // Windows. That shell expands braces and wildcards in the
            // arguments that a Windows program gives it (`HEAD^{commit}`
            // becomes `HEAD^commit`). This setting turns that off.
            vars.insert("MSYS".into(), "noglob".into());
        }
        let store = Store::open(&root.join(DATABASE_FILE)).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let git = runner(&vars, &manager, extra, None);
        Self {
            _dir: dir,
            root,
            vars,
            store,
            manager,
            git,
        }
    }

    /// A git runner with the variables of the fixture and `extra`. With
    /// `first_dir`, that folder comes first in its `PATH`.
    fn runner(&self, extra: &[(&str, &str)], first_dir: Option<&Path>) -> Git {
        runner(&self.vars, &self.manager, extra, first_dir)
    }

    /// The git of the tests.
    fn real_git(&self) -> PathBuf {
        find_git(
            self.vars.get(OsStr::new("PATH")).map(OsString::as_os_str),
            &platform::system_git(),
        )
        .expect("git for the tests")
    }

    /// A `git` script in `<root>/fake-bin` that writes a line for each run to
    /// `git.log` (the arguments, `GIT_OPTIONAL_LOCKS`, `GIT_TERMINAL_PROMPT`
    /// and `GIT_DIR`), then runs the real git. When `git.hang` exists, it
    /// sleeps in place of git. Returns the folder.
    fn fake_git(&self) -> PathBuf {
        let bin = self.root.join("fake-bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = format!(
            "#!/bin/sh\nprintf '%s|%s|%s|%s\\n' \"$*\" \"${{GIT_OPTIONAL_LOCKS-unset}}\" \"${{GIT_TERMINAL_PROMPT-unset}}\" \"${{GIT_DIR-unset}}\" >> \"$0.log\"\nif [ -f \"$0.hang\" ]; then exec sleep 30; fi\nexec '{}' \"$@\"\n",
            self.real_git().display()
        );
        let path = bin.join("git");
        std::fs::write(&path, script).unwrap();
        platform::set_mode(&path, 0o755).unwrap();
        bin
    }

    /// Runs git directly (not through the manager), for the set-up and the
    /// checks of a test. Returns stdout.
    fn sh(&self, dir: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new(self.real_git())
            .arg("-C")
            .arg(dir)
            .args(args)
            .env_clear()
            .envs(&self.vars)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// A repository on `main` with one commit.
    fn repo(&self, name: &str) -> PathBuf {
        let repo = self.root.join(name);
        std::fs::create_dir_all(&repo).unwrap();
        self.sh(&repo, &["init", "-q", "-b", "main"]);
        self.commit(&repo, "README.md", "first");
        repo
    }

    /// Writes a file and commits it.
    fn commit(&self, dir: &Path, file: &str, text: &str) {
        std::fs::write(dir.join(file), text).unwrap();
        self.sh(dir, &["add", file]);
        self.sh(dir, &["commit", "-q", "-m", text]);
    }

    fn plan(&self, repo: &Path, member: &str, base: Option<&str>) -> WorktreePlan {
        plan(
            repo.to_str().unwrap(),
            "Billing",
            &RoomId::from(ROOM_ID),
            member,
            base,
        )
    }

    fn branches(&self, repo: &Path) -> Vec<String> {
        self.sh(
            repo,
            &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
        )
        .lines()
        .map(str::to_owned)
        .collect()
    }

    fn current_branch(&self, dir: &Path) -> String {
        self.sh(dir, &["rev-parse", "--abbrev-ref", "HEAD"])
            .trim()
            .to_owned()
    }

    /// Each git run of the runner is a row of `child_processes` with the
    /// owner `worktree`, and each one ended. Returns the count of rows.
    async fn assert_each_run_ended(&self) -> usize {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let rows = self.store.process_log().all_children().await.unwrap();
            let open = rows.iter().filter(|row| row.ended_at.is_none()).count();
            if open == 0 && self.manager.live_children().is_empty() {
                assert!(rows.iter().all(|row| row.owner == GIT_OWNER), "{rows:?}");
                return rows.len();
            }
            assert!(std::time::Instant::now() < deadline, "open rows: {rows:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test]
async fn ensure_adds_a_worktree_on_a_new_branch_from_head() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", None);
    f.git.ensure(&plan, true).await.unwrap();
    assert!(plan.path.join("README.md").is_file());
    assert_eq!(f.current_branch(&plan.path), plan.branch);
    assert_eq!(
        f.sh(&plan.path, &["rev-parse", "HEAD"]),
        f.sh(&repo, &["rev-parse", "main"])
    );
    assert!(plan.path.starts_with(repo.join(".aichatrooms/worktrees")));
    let runs = f.assert_each_run_ended().await;
    assert!(runs >= 3, "runs: {runs}");
}

#[tokio::test]
async fn ensure_uses_the_base_branch_of_the_room() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    f.sh(&repo, &["checkout", "-q", "-b", "dev"]);
    f.commit(&repo, "dev.txt", "dev work");
    f.sh(&repo, &["checkout", "-q", "main"]);
    let plan = f.plan(&repo, "impl", Some("dev"));
    f.git.ensure(&plan, true).await.unwrap();
    assert!(plan.path.join("dev.txt").is_file());
    // A main checkout with uncommitted changes: the worktree has the last
    // commit of the base only.
    std::fs::write(repo.join("README.md"), "changed").unwrap();
    let second = f.plan(&repo, "reviewer", None);
    f.git.ensure(&second, true).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(second.path.join("README.md")).unwrap(),
        "first"
    );
}

#[tokio::test]
async fn ensure_accepts_the_worktree_that_exists() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", None);
    f.git.ensure(&plan, true).await.unwrap();
    std::fs::write(plan.path.join("work.txt"), "kept").unwrap();
    // Case 1, also on a first start (a retry before the first session).
    f.git.ensure(&plan, true).await.unwrap();
    f.git.ensure(&plan, false).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(plan.path.join("work.txt")).unwrap(),
        "kept"
    );
    f.assert_each_run_ended().await;
}

#[tokio::test]
async fn ensure_refuses_a_path_that_is_something_else() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", None);
    std::fs::create_dir_all(&plan.path).unwrap();
    std::fs::write(plan.path.join("mine.txt"), "user data").unwrap();
    assert_eq!(
        f.git.ensure(&plan, true).await,
        Err(WorktreeError::PathTaken(plan.path.clone()))
    );
    assert!(plan.path.join("mine.txt").is_file());
    // A worktree of the repository on another branch is also taken.
    let other = f.plan(&repo, "other", None);
    f.sh(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "elsewhere",
            other.path.to_str().unwrap(),
        ],
    );
    assert_eq!(
        f.git.ensure(&other, false).await,
        Err(WorktreeError::PathTaken(other.path.clone()))
    );
}

#[tokio::test]
async fn a_first_start_refuses_a_branch_that_exists() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", None);
    // The branch has a commit of its own.
    f.sh(&repo, &["checkout", "-q", "-b", &plan.branch]);
    f.commit(&repo, "own.txt", "own work");
    f.sh(&repo, &["checkout", "-q", "main"]);
    let error = f.git.ensure(&plan, true).await.unwrap_err();
    assert_eq!(error, WorktreeError::BranchExists(plan.branch.clone()));
    assert_eq!(
        error.to_string(),
        format!(
            "the branch {} exists; delete it or rename the room",
            plan.branch
        )
    );
    assert!(!plan.path.exists());
}

/// Issue #248: an app quit can stop git during a first `git worktree add`.
/// git then keeps the branch, at the base commit. The next first start
/// deletes that branch and adds the worktree. A branch at the base commit
/// that another worktree uses stays.
#[tokio::test]
async fn a_first_start_replaces_the_branch_of_an_add_that_stopped() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", None);
    f.sh(&repo, &["branch", &plan.branch]);
    f.git.ensure(&plan, true).await.unwrap();
    assert_eq!(f.current_branch(&plan.path), plan.branch);

    let other = f.plan(&repo, "review", None);
    f.sh(&repo, &["branch", &other.branch]);
    let elsewhere = f.root.join("elsewhere");
    f.sh(
        &repo,
        &[
            "worktree",
            "add",
            elsewhere.to_str().unwrap(),
            &other.branch,
        ],
    );
    assert_eq!(
        f.git.ensure(&other, true).await,
        Err(WorktreeError::BranchExists(other.branch.clone()))
    );
    assert!(f.branches(&repo).contains(&other.branch));
    f.assert_each_run_ended().await;
}

#[tokio::test]
async fn a_later_start_adds_the_worktree_again_on_its_branch() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", None);
    f.git.ensure(&plan, true).await.unwrap();
    f.commit(&plan.path, "work.txt", "agent work");
    // The user deletes the folder. git still lists the worktree.
    std::fs::remove_dir_all(&plan.path).unwrap();
    f.git.ensure(&plan, false).await.unwrap();
    assert_eq!(f.current_branch(&plan.path), plan.branch);
    assert_eq!(
        std::fs::read_to_string(plan.path.join("work.txt")).unwrap(),
        "agent work"
    );
    f.assert_each_run_ended().await;
}

#[tokio::test]
async fn a_later_start_with_no_branch_makes_a_new_one() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", None);
    f.git.ensure(&plan, false).await.unwrap();
    assert_eq!(f.current_branch(&plan.path), plan.branch);
}

#[tokio::test]
async fn ensure_refuses_a_folder_that_is_not_a_repository() {
    let f = Fixture::new().await;
    let folder = f.root.join("plain");
    std::fs::create_dir_all(&folder).unwrap();
    let plan = f.plan(&folder, "impl", None);
    assert_eq!(
        f.git.ensure(&plan, true).await,
        Err(WorktreeError::NotARepo(folder.clone()))
    );
    assert!(!folder.join(".aichatrooms").exists());
    f.assert_each_run_ended().await;
}

#[tokio::test]
async fn the_exclude_line_is_added_one_time_and_hides_the_worktrees() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    f.git
        .ensure(&f.plan(&repo, "impl", None), true)
        .await
        .unwrap();
    f.git
        .ensure(&f.plan(&repo, "reviewer", None), true)
        .await
        .unwrap();
    f.git
        .ensure(&f.plan(&repo, "impl", None), false)
        .await
        .unwrap();
    let exclude = std::fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
    assert_eq!(
        exclude
            .lines()
            .filter(|line| line.trim() == EXCLUDE_LINE)
            .count(),
        1
    );
    assert_eq!(
        f.sh(&repo, &["status", "--porcelain", "--untracked-files=all"]),
        ""
    );
}

#[test]
fn the_exclude_line_keeps_the_lines_of_the_user() {
    let dir = tempfile::tempdir().unwrap();
    // No info folder yet.
    assert!(add_exclude_line(dir.path()).unwrap());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("info/exclude")).unwrap(),
        "/.aichatrooms/\n"
    );
    // A file with no newline at its end.
    std::fs::write(dir.path().join("info/exclude"), "# mine\n*.log").unwrap();
    assert!(add_exclude_line(dir.path()).unwrap());
    assert!(!add_exclude_line(dir.path()).unwrap());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("info/exclude")).unwrap(),
        "# mine\n*.log\n/.aichatrooms/\n"
    );
}

#[tokio::test]
async fn status_counts_the_commits_ahead_and_sees_a_dirty_worktree() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", Some("main"));
    f.git.ensure(&plan, true).await.unwrap();
    f.commit(&plan.path, "one.txt", "one");
    f.commit(&plan.path, "two.txt", "two");
    let status = f.git.status(&plan).await.unwrap();
    assert!(status.exists);
    assert_eq!(status.branch, plan.branch);
    assert_eq!(status.base.as_deref(), Some("main"));
    assert_eq!(status.ahead, Some(2));
    assert_eq!(status.dirty, Some(false));
    std::fs::write(plan.path.join("new.txt"), "uncommitted").unwrap();
    assert_eq!(f.git.status(&plan).await.unwrap().dirty, Some(true));
    // The folder is gone: the branch still counts.
    std::fs::remove_dir_all(&plan.path).unwrap();
    let status = f.git.status(&plan).await.unwrap();
    assert!(!status.exists);
    assert_eq!(status.ahead, Some(2));
    assert_eq!(status.dirty, None);
    f.assert_each_run_ended().await;
}

#[tokio::test]
async fn status_of_a_worktree_that_was_never_made() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let status = f.git.status(&f.plan(&repo, "impl", None)).await.unwrap();
    assert!(!status.exists);
    assert_eq!((status.ahead, status.dirty), (None, None));
}

#[tokio::test]
async fn remove_refuses_a_dirty_worktree_without_force_and_keeps_the_branch() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", None);
    f.git.ensure(&plan, true).await.unwrap();
    f.commit(&plan.path, "work.txt", "agent work");
    std::fs::write(plan.path.join("draft.txt"), "uncommitted").unwrap();
    assert_eq!(f.git.remove(&plan, false).await, Err(WorktreeError::Dirty));
    assert!(plan.path.join("draft.txt").is_file());
    f.git.remove(&plan, true).await.unwrap();
    assert!(!plan.path.exists());
    assert!(f.branches(&repo).contains(&plan.branch));
    assert_eq!(
        f.sh(&repo, &["show", &format!("{}:work.txt", plan.branch)]),
        "agent work"
    );
    // A second remove finds nothing to do.
    f.git.remove(&plan, false).await.unwrap();
    f.assert_each_run_ended().await;
}

#[tokio::test]
async fn remove_of_a_clean_worktree_needs_no_force() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", None);
    f.git.ensure(&plan, true).await.unwrap();
    f.git.remove(&plan, false).await.unwrap();
    assert!(!plan.path.exists());
    // The folder of the room goes with its last worktree.
    assert!(!plan.path.parent().unwrap().exists());
    assert!(f.branches(&repo).contains(&plan.branch));
}

#[tokio::test]
async fn remove_never_deletes_a_folder_that_is_not_the_worktree() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", None);
    std::fs::create_dir_all(&plan.path).unwrap();
    assert_eq!(
        f.git.remove(&plan, true).await,
        Err(WorktreeError::PathTaken(plan.path.clone()))
    );
    assert!(plan.path.is_dir());
}

#[tokio::test]
async fn inspect_a_folder_that_is_not_a_repository() {
    let f = Fixture::new().await;
    let folder = f.root.join("plain");
    std::fs::create_dir_all(&folder).unwrap();
    let info = f.git.inspect(&folder).await;
    assert!(!info.is_git);
    assert!(!info.missing);
    assert_eq!(info.toplevel, None);
    assert!(info.error.is_some());
    // A folder that does not exist, and a file.
    let file = f.root.join("file");
    std::fs::write(&file, "text").unwrap();
    for path in [f.root.join("gone"), file.clone(), file.join("inner")] {
        let info = f.git.inspect(&path).await;
        assert!(!info.is_git && info.missing, "{info:?}");
        assert!(info.error.is_some());
    }
    f.assert_each_run_ended().await;
}

#[tokio::test]
async fn inspect_a_folder_inside_a_repository() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    f.sh(&repo, &["branch", "feature"]);
    let inner = repo.join("src/deep");
    std::fs::create_dir_all(&inner).unwrap();
    let info = f.git.inspect(&inner).await;
    assert!(info.is_git, "{info:?}");
    assert_eq!(info.path, inner.to_string_lossy());
    assert_eq!(info.toplevel.as_deref(), repo.to_str());
    assert_eq!(info.branch.as_deref(), Some("main"));
    assert_eq!(info.branches, ["feature", "main"]);
    assert!(!info.dirty);
    assert_eq!(info.error, None);
    std::fs::write(repo.join("README.md"), "changed").unwrap();
    assert!(f.git.inspect(&repo).await.dirty);
    f.assert_each_run_ended().await;
}

#[tokio::test]
async fn inspect_a_detached_head() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    f.sh(&repo, &["checkout", "-q", "--detach"]);
    let info = f.git.inspect(&repo).await;
    assert!(info.is_git);
    assert_eq!(info.branch, None);
    assert_eq!(info.error, None);
}

#[tokio::test]
async fn a_repository_variable_of_the_shell_has_no_effect() {
    let f = Fixture::with_vars(&[("GIT_DIR", "/nonexistent/.git")]).await;
    let repo = f.repo("repo");
    let info = f.git.inspect(&repo).await;
    assert!(info.is_git, "{info:?}");
    f.git
        .ensure(&f.plan(&repo, "impl", None), true)
        .await
        .unwrap();
}

#[test]
fn git_is_found_on_the_path_then_at_the_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fallback = dir.path().join("fallback-git");
    let path_var = std::env::join_paths([&bin]).unwrap();
    assert_eq!(find_git(Some(&path_var), &fallback), None);
    std::fs::write(&fallback, "#!/bin/sh\n").unwrap();
    platform::set_mode(&fallback, 0o755).unwrap();
    assert_eq!(find_git(None, &fallback), Some(fallback.clone()));
    let on_path = bin.join("git");
    // No `#!` line yet: Windows has no permission bits, and a file with a
    // `#!` line can start there.
    std::fs::write(&on_path, "\n").unwrap();
    // A file that is not executable is skipped.
    assert_eq!(find_git(Some(&path_var), &fallback), Some(fallback.clone()));
    std::fs::write(&on_path, "#!/bin/sh\n").unwrap();
    platform::set_mode(&on_path, 0o755).unwrap();
    assert_eq!(find_git(Some(&path_var), &fallback), Some(on_path));
}

#[test]
fn the_git_not_found_text_has_the_hint_of_the_platform() {
    assert_eq!(
        WorktreeError::GitNotFound.to_string(),
        format!("git is not installed; {}", platform::GIT_INSTALL_HINT)
    );
}

#[test]
fn the_worktree_list_is_parsed() {
    let text = "worktree /r\nHEAD abc\nbranch refs/heads/main\n\n\
                worktree /r/.aichatrooms/worktrees/s/impl\nHEAD def\nbranch refs/heads/aichatrooms/s/impl\n\n\
                worktree /r/x\nHEAD 123\ndetached\nprunable gitdir file points to non-existent location\n";
    let entries = parse_worktree_list(text);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].branch.as_deref(), Some("main"));
    assert_eq!(
        entries[1].path,
        PathBuf::from("/r/.aichatrooms/worktrees/s/impl")
    );
    assert_eq!(entries[1].branch.as_deref(), Some("aichatrooms/s/impl"));
    assert_eq!(entries[2].branch, None);
    assert!(entries[2].prunable);
    assert!(!entries[1].prunable);
    assert!(entries.iter().all(|entry| entry.locked.is_none()));
}

/// The lock of an entry and its reason: only the lock of an add that did not
/// end has the reason "initializing".
#[test]
fn the_lock_of_a_worktree_entry_is_parsed() {
    let text = "worktree /r\nHEAD abc\nbranch refs/heads/main\n\n\
                worktree /r/a\nHEAD def\nbranch refs/heads/a\nlocked initializing\n\n\
                worktree /r/b\nHEAD def\nbranch refs/heads/b\nlocked\n\n\
                worktree /r/c\nHEAD def\nbranch refs/heads/c\nlocked a disk of the user\n";
    let locks: Vec<Option<String>> = parse_worktree_list(text)
        .into_iter()
        .map(|entry| entry.locked)
        .collect();
    assert_eq!(
        locks,
        [
            None,
            Some("initializing".to_owned()),
            Some(String::new()),
            Some("a disk of the user".to_owned()),
        ]
    );
}

/// The paths of `git worktree list` of a repository.
fn listed(f: &Fixture, repo: &Path) -> Vec<PathBuf> {
    // Paths, not texts: Git for Windows prints `/` between the parts.
    f.sh(repo, &["worktree", "list", "--porcelain"])
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(PathBuf::from)
        .collect()
}

#[tokio::test]
async fn a_missing_worktree_of_the_user_stays_listed() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    // A worktree of the user on a disk that is not mounted now.
    let external = f.root.join("external");
    std::fs::create_dir_all(&external).unwrap();
    let user_wt = external.join("user-wt");
    f.sh(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "user",
            user_wt.to_str().unwrap(),
        ],
    );
    std::fs::rename(&external, f.root.join("unmounted")).unwrap();
    let plan = f.plan(&repo, "impl", None);
    f.git.ensure(&plan, true).await.unwrap();
    // Case 4: the user deleted the folder of the member.
    std::fs::remove_dir_all(&plan.path).unwrap();
    f.git.ensure(&plan, false).await.unwrap();
    assert_eq!(f.current_branch(&plan.path), plan.branch);
    assert!(listed(&f, &repo).contains(&user_wt));
    // `remove` of a worktree whose folder is gone.
    std::fs::remove_dir_all(&plan.path).unwrap();
    f.git.remove(&plan, false).await.unwrap();
    let paths = listed(&f, &repo);
    assert!(paths.contains(&user_wt), "{paths:?}");
    assert!(!paths.contains(&plan.path), "{paths:?}");
    assert!(f.branches(&repo).contains(&plan.branch));
}

#[tokio::test]
async fn ensure_refuses_a_plain_folder_at_a_stale_entry() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", None);
    f.git.ensure(&plan, true).await.unwrap();
    std::fs::remove_dir_all(&plan.path).unwrap();
    std::fs::create_dir_all(&plan.path).unwrap();
    assert_eq!(
        f.git.ensure(&plan, false).await,
        Err(WorktreeError::PathTaken(plan.path.clone()))
    );
    assert_eq!(
        f.git.remove(&plan, true).await,
        Err(WorktreeError::PathTaken(plan.path.clone()))
    );
    assert!(plan.path.is_dir());
}

#[tokio::test]
async fn a_link_in_the_folder_of_the_app_is_refused() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let outside = f.root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    platform::dir_link(&outside, &repo.join(".aichatrooms")).unwrap();
    let plan = f.plan(&repo, "impl", None);
    assert_eq!(
        f.git.ensure(&plan, true).await,
        Err(WorktreeError::PathTaken(plan.path.clone()))
    );
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    assert!(!f.branches(&repo).contains(&plan.branch));
}

#[tokio::test]
async fn a_path_outside_the_folder_of_the_app_is_refused() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let user_wt = f.root.join("user-wt");
    f.sh(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "user",
            user_wt.to_str().unwrap(),
        ],
    );
    std::fs::write(user_wt.join("draft.txt"), "uncommitted").unwrap();
    // An old row that names a worktree of the user.
    let row = WorktreePlan {
        repo: repo.clone(),
        path: user_wt.clone(),
        branch: "aichatrooms/old/impl".to_owned(),
        base: None,
    };
    assert_eq!(
        f.git.remove(&row, true).await,
        Err(WorktreeError::PathTaken(user_wt.clone()))
    );
    assert!(user_wt.join("draft.txt").is_file());
    let climbs = WorktreePlan {
        path: repo.join(".aichatrooms/worktrees/../../../user-wt"),
        ..row.clone()
    };
    assert!(matches!(
        f.git.remove(&climbs, true).await,
        Err(WorktreeError::PathTaken(_))
    ));
    let deep = WorktreePlan {
        path: repo.join(".aichatrooms/worktrees/a/b/c"),
        ..row.clone()
    };
    assert!(matches!(
        f.git.ensure(&deep, true).await,
        Err(WorktreeError::PathTaken(_))
    ));
    // A branch that is not a branch of the app.
    let mut other_branch = f.plan(&repo, "impl", None);
    other_branch.branch = "main".to_owned();
    assert!(matches!(
        f.git.ensure(&other_branch, false).await,
        Err(WorktreeError::Git { step: "plan", .. })
    ));
    assert!(user_wt.join("draft.txt").is_file());
}

#[tokio::test]
async fn ensure_refuses_a_folder_inside_a_repository() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let inner = repo.join("src");
    std::fs::create_dir_all(&inner).unwrap();
    let plan = f.plan(&inner, "impl", None);
    assert_eq!(
        f.git.ensure(&plan, true).await,
        Err(WorktreeError::NotARepo(inner.clone()))
    );
    assert!(!inner.join(".aichatrooms").exists());
    assert!(!f.branches(&repo).contains(&plan.branch));
    assert!(
        !repo.join(".git/info/exclude").is_file() || {
            let text = std::fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
            !text.lines().any(|line| line == EXCLUDE_LINE)
        }
    );
}

/// Sets a smudge filter for each file of the repository.
///
/// The filter is in the global file of the user (`GIT_CONFIG_GLOBAL` of the
/// fixture): `git worktree add` runs only the filters of the user (issue
/// #360).
fn smudge(f: &Fixture, repo: &Path, command: &str, required: bool) {
    f.sh(repo, &["config", "--global", "filter.test.smudge", command]);
    f.sh(
        repo,
        &[
            "config",
            "--global",
            "filter.test.required",
            if required { "true" } else { "false" },
        ],
    );
}

/// A repository whose files pass the filter `test` at each checkout.
fn filtered_repo(f: &Fixture) -> PathBuf {
    let repo = f.repo("repo");
    f.commit(&repo, ".gitattributes", "* filter=test\n");
    repo
}

#[tokio::test]
async fn a_failed_add_leaves_no_branch_and_the_retry_works() {
    let f = Fixture::new().await;
    let repo = filtered_repo(&f);
    smudge(&f, &repo, "false", true);
    let plan = f.plan(&repo, "impl", None);
    let error = f.git.ensure(&plan, true).await.unwrap_err();
    assert!(
        matches!(
            error,
            WorktreeError::Git {
                step: "worktree add",
                ..
            }
        ),
        "{error:?}"
    );
    assert!(!f.branches(&repo).contains(&plan.branch));
    assert!(!listed(&f, &repo).contains(&plan.path));
    smudge(&f, &repo, "cat", true);
    // The retry is again a first start: the member has no session row.
    f.git.ensure(&plan, true).await.unwrap();
    assert_eq!(f.current_branch(&plan.path), plan.branch);
    f.assert_each_run_ended().await;
}

#[tokio::test]
async fn an_add_over_its_limit_is_stopped_and_leaves_no_branch() {
    let f = Fixture::new().await;
    let repo = filtered_repo(&f);
    smudge(&f, &repo, "sleep 5; cat", true);
    let plan = f.plan(&repo, "impl", None);
    let slow = f
        .runner(&[], None)
        .with_limits(Duration::from_millis(800), Duration::from_secs(10));
    assert_eq!(
        slow.ensure(&plan, true).await,
        Err(WorktreeError::Timeout("worktree add"))
    );
    f.assert_each_run_ended().await;
    // On Windows the stop ends git at once, with no time to clean up: git
    // leaves its half-made worktree with a lock, and `undo_add` removes it.
    assert!(!f.branches(&repo).contains(&plan.branch));
    assert!(!listed(&f, &repo).contains(&plan.path));
    smudge(&f, &repo, "cat", true);
    // A half-made folder that git did not remove would give `PathTaken`.
    f.git.ensure(&plan, true).await.unwrap();
    assert_eq!(f.current_branch(&plan.path), plan.branch);
}

/// A `git` script for issue #452: it prints `git worktree list --porcelain`
/// with no `locked` line (as a git before 2.31 does), and it makes each
/// `git worktree add` a stopped add: the real add, then the lock `reason`
/// in each admin folder of the repository, then the exit code 1. It writes
/// the `LC_ALL` of each add to `git.locale`. Returns the folder.
fn old_git_with_a_stopped_add(f: &Fixture, repo: &Path, reason: &str) -> PathBuf {
    let bin = f.root.join("old-git-bin");
    std::fs::create_dir_all(&bin).unwrap();
    // A shell path with `/` between its parts, also on Windows.
    let admin = repo
        .join(".git")
        .join("worktrees")
        .to_string_lossy()
        .replace('\\', "/");
    let script = format!(
        "#!/bin/sh\n\
         case \" $* \" in\n\
         *' worktree list '*) '{git}' \"$@\" | grep -v '^locked'; exit 0 ;;\n\
         *' worktree add '*)\n\
           printf '%s\\n' \"${{LC_ALL-unset}}\" >> \"$0.locale\"\n\
           '{git}' \"$@\" || exit $?\n\
           for dir in '{admin}'/*/; do printf '%s\\n' '{reason}' > \"${{dir}}{lock}\"; done\n\
           exit 1 ;;\n\
         esac\n\
         exec '{git}' \"$@\"\n",
        git = f.real_git().display(),
        lock = "locked",
    );
    let path = bin.join("git");
    std::fs::write(&path, script).unwrap();
    platform::set_mode(&path, 0o755).unwrap();
    bin
}

/// Issue #452: a git that prints no `locked` line in its worktree list (git
/// before 2.31). The undo of a stopped add reads the lock file of the entry:
/// with the reason of the add, it removes the half-made worktree and the
/// branch, so a retry works. The add run gets `LC_ALL=C`, so that git
/// writes the reason in English.
#[tokio::test]
async fn the_undo_of_a_stopped_add_reads_the_lock_file_of_an_old_git() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", None);
    let bin = old_git_with_a_stopped_add(&f, &repo, "initializing");
    let old = f.runner(&[], Some(&bin));
    assert!(matches!(
        old.ensure(&plan, true).await,
        Err(WorktreeError::Git { .. })
    ));
    assert_eq!(
        std::fs::read_to_string(bin.join("git.locale")).unwrap(),
        "C\n"
    );
    assert!(!listed(&f, &repo).contains(&plan.path));
    assert!(!f.branches(&repo).contains(&plan.branch));
    f.git.ensure(&plan, true).await.unwrap();
    assert_eq!(f.current_branch(&plan.path), plan.branch);
    f.assert_each_run_ended().await;
}

/// Issue #452: with an old git, a lock with another reason is a lock of the
/// user. The undo of the add removes neither the entry nor its lock.
#[tokio::test]
async fn the_undo_of_an_add_keeps_a_lock_of_the_user_with_an_old_git() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", None);
    let bin = old_git_with_a_stopped_add(&f, &repo, "a disk of the user");
    let old = f.runner(&[], Some(&bin));
    assert!(old.ensure(&plan, true).await.is_err());
    assert!(listed(&f, &repo).contains(&plan.path));
    let locks: Vec<String> = std::fs::read_dir(repo.join(".git").join("worktrees"))
        .unwrap()
        .map(|item| std::fs::read_to_string(item.unwrap().path().join("locked")).unwrap())
        .collect();
    assert_eq!(locks, ["a disk of the user\n"]);
    assert!(f.branches(&repo).contains(&plan.branch));
    f.assert_each_run_ended().await;
}

/// A name that the system keeps for a device gets a clear error before any
/// git run (Windows; Unix has no such name).
#[tokio::test]
async fn a_device_name_of_the_system_is_refused_with_a_clear_text() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "nul", None);
    let result = f.git.ensure(&plan, true).await;
    if platform::is_reserved_file_name("nul") {
        assert_eq!(result, Err(WorktreeError::ReservedName("nul".to_owned())));
        assert!(!f.branches(&repo).contains(&plan.branch));
        assert_eq!(f.assert_each_run_ended().await, 0);
    } else {
        result.unwrap();
    }
}

/// A lock of the branch that another git holds stays. The add fails on it
/// at once, and the undo of the add removes no lock that its own stopped
/// git did not make.
#[tokio::test]
async fn a_branch_lock_of_another_git_stays() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", None);
    let mut lock = repo.join(".git").join("refs").join("heads");
    lock.extend(plan.branch.split('/'));
    let mut name = lock.into_os_string();
    name.push(".lock");
    let lock = PathBuf::from(name);
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    std::fs::write(&lock, "").unwrap();
    assert!(matches!(
        f.git.ensure(&plan, true).await,
        Err(WorktreeError::Git { .. })
    ));
    assert!(lock.is_file(), "the lock of another git is gone");
    f.assert_each_run_ended().await;
}

#[tokio::test]
async fn a_run_over_its_limit_is_stopped() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let bin = f.fake_git();
    std::fs::write(bin.join("git.hang"), "").unwrap();
    let git = f
        .runner(&[], Some(&bin))
        .with_limits(Duration::from_secs(30), Duration::from_millis(300));
    let started = std::time::Instant::now();
    assert_eq!(
        git.status(&f.plan(&repo, "impl", None)).await,
        Err(WorktreeError::Timeout("rev-parse"))
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(f.assert_each_run_ended().await, 1);
    for row in f.store.process_log().all_children().await.unwrap() {
        let pid = row.pid.expect("a started run has a pid");
        assert!(platform::facts(pid).is_none(), "pid {pid} still runs");
    }
    let info = git.inspect(&repo).await;
    assert!(!info.is_git);
    assert_eq!(
        info.error,
        Some(WorktreeError::Timeout("rev-parse").to_string())
    );
}

#[tokio::test]
async fn each_read_takes_no_optional_lock_and_no_run_can_prompt() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let bin = f.fake_git();
    let git = f.runner(&[("GIT_DIR", "/nonexistent/.git")], Some(&bin));
    let plan = f.plan(&repo, "impl", None);
    git.ensure(&plan, true).await.unwrap();
    git.status(&plan).await.unwrap();
    git.inspect(&repo).await;
    git.remove(&plan, false).await.unwrap();
    let log = std::fs::read_to_string(bin.join("git.log")).unwrap();
    let mut reads = 0;
    let mut writes = 0;
    for line in log.lines() {
        let fields: Vec<&str> = line.rsplitn(4, '|').collect();
        let [git_dir, prompt, locks, args] = fields.as_slice() else {
            panic!("bad line: {line}");
        };
        assert_eq!((*prompt, *git_dir), ("0", "unset"), "{line}");
        let write = [" worktree add ", " worktree remove "]
            .iter()
            .any(|command| args.contains(command));
        if write {
            writes += 1;
            assert_eq!(*locks, "unset", "{line}");
        } else {
            reads += 1;
            assert_eq!(*locks, "0", "{line}");
        }
    }
    assert!(log.contains(" status --porcelain"), "{log}");
    assert_eq!(writes, 2, "{log}");
    assert!(reads > 8, "{log}");
}

/// A `git` script in `<root>/overlap-bin` that runs the real git. Each
/// `git worktree ...` run holds the folder `git.busy` for its whole run, with
/// a short wait before git, and writes a line to `git.overlap` when another
/// run holds it. Returns the folder.
fn overlap_git(f: &Fixture) -> PathBuf {
    let bin = f.root.join("overlap-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\nif [ \"$3\" != worktree ]; then exec '{git}' \"$@\"; fi\nown=0\nif mkdir \"$0.busy\" 2>/dev/null; then own=1; else echo \"$*\" >> \"$0.overlap\"; fi\nsleep 0.1\n'{git}' \"$@\"\nstatus=$?\nif [ $own = 1 ]; then rmdir \"$0.busy\"; fi\nexit $status\n",
        git = f.real_git().display()
    );
    let path = bin.join("git");
    std::fs::write(&path, script).unwrap();
    platform::set_mode(&path, 0o755).unwrap();
    bin
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_calls_in_one_repository_run_one_worktree_step_at_a_time() {
    // Issue #253: two `git worktree add` runs on one repository at the same
    // time can fail.
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let bin = overlap_git(&f);
    let git = f.runner(&[], Some(&bin));
    let plans: Vec<WorktreePlan> = (0..6)
        .map(|n| f.plan(&repo, &format!("agent-{n}"), None))
        .collect();
    let ensures = plans.iter().map(|plan| git.ensure(plan, true));
    for result in futures::future::join_all(ensures).await {
        result.unwrap();
    }
    for plan in &plans {
        assert_eq!(f.current_branch(&plan.path), plan.branch);
    }
    // Issue #248: the calls of `status` also run at the same time.
    let statuses = plans.iter().map(|plan| git.status(plan));
    for status in futures::future::join_all(statuses).await {
        assert!(status.unwrap().exists);
    }
    let removes = plans.iter().map(|plan| git.remove(plan, false));
    for result in futures::future::join_all(removes).await {
        result.unwrap();
    }
    for plan in &plans {
        assert!(!plan.path.exists(), "{}", plan.path.display());
        assert!(f.branches(&repo).contains(&plan.branch));
    }
    let overlaps = std::fs::read_to_string(bin.join("git.overlap")).unwrap_or_default();
    assert!(
        overlaps.is_empty(),
        "worktree runs at the same time:\n{overlaps}"
    );
    f.assert_each_run_ended().await;
}

#[test]
fn parallel_calls_add_one_exclude_line() {
    for _ in 0..20 {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || add_exclude_line(&path).unwrap())
            })
            .collect();
        let added = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .filter(|added| *added)
            .count();
        assert_eq!(added, 1);
        let text = std::fs::read_to_string(path.join("info/exclude")).unwrap();
        assert_eq!(text, "/.aichatrooms/\n");
    }
}

#[test]
fn the_stub_git_of_macos_counts_as_no_git() {
    // macOS has the stub and names `xcode-select` in its hint. Other systems
    // have no stub.
    let has_stub = platform::GIT_INSTALL_HINT.contains("xcode-select");
    for text in [
        "xcrun: error: invalid active developer path (/Library/Developer/CommandLineTools)",
        "xcode-select: note: No developer tools were found, requesting install.",
    ] {
        assert_eq!(platform::git_stub_without_tools(text), has_stub, "{text}");
    }
    assert!(!platform::git_stub_without_tools(
        "fatal: not a git repository (or any of the parent directories): .git"
    ));
}

/// Waits until the folder of the plan exists: `git worktree add` makes it
/// before the checkout. The limit is long: on Windows the start of a process
/// is slow when many tests start processes at the same time.
async fn wait_for_folder(plan: &WorktreePlan) {
    let deadline = std::time::Instant::now() + Duration::from_secs(40);
    while !plan.path.exists() {
        assert!(std::time::Instant::now() < deadline, "no worktree add");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Issue #248: a call of `ensure` that is dropped during its
/// `git worktree add` keeps the lock of the repository until that git run
/// ended. The next call for the same repository runs no worktree step
/// before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dropped_ensure_keeps_the_repository_lock_until_git_ends() {
    let f = Fixture::new().await;
    let repo = filtered_repo(&f);
    smudge(&f, &repo, "sleep 2; cat", true);
    let bin = overlap_git(&f);
    let git = f.runner(&[], Some(&bin));
    let first = f.plan(&repo, "first", None);
    let second = f.plan(&repo, "second", None);
    let mut dropped = Box::pin(git.ensure(&first, false));
    tokio::select! {
        result = &mut dropped => panic!("the add ended before the drop: {result:?}"),
        () = wait_for_folder(&first) => {}
    }
    drop(dropped);
    git.ensure(&second, true).await.unwrap();
    let overlaps = std::fs::read_to_string(bin.join("git.overlap")).unwrap_or_default();
    assert!(
        overlaps.is_empty(),
        "worktree runs at the same time:\n{overlaps}"
    );
    // The task of the dropped call ended its steps.
    assert_eq!(f.current_branch(&first.path), first.branch);
    assert_eq!(f.current_branch(&second.path), second.branch);
    f.assert_each_run_ended().await;
}

/// Issue #248: `delete_worktree` takes no lock of the supervisor. A
/// `remove` during an `ensure` of the same plan waits for the lock of the
/// repository, so it never runs between the steps of the `ensure`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_remove_during_an_ensure_of_the_same_plan_waits_for_it() {
    let f = Fixture::new().await;
    let repo = filtered_repo(&f);
    smudge(&f, &repo, "sleep 1; cat", false);
    let plan = f.plan(&repo, "impl", None);
    let ensure = tokio::spawn({
        let (git, plan) = (f.git.clone(), plan.clone());
        async move { git.ensure(&plan, true).await }
    });
    wait_for_folder(&plan).await;
    f.git.remove(&plan, false).await.unwrap();
    ensure.await.unwrap().unwrap();
    assert!(!plan.path.exists());
    assert!(f.branches(&repo).contains(&plan.branch));
    f.assert_each_run_ended().await;
}

/// Review of PR #251: `toplevel` runs one git command.
#[tokio::test]
async fn toplevel_runs_one_git_command() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let inner = repo.join("src");
    std::fs::create_dir_all(&inner).unwrap();
    let bin = f.fake_git();
    let git = f.runner(&[], Some(&bin));
    assert_eq!(git.toplevel(&inner).await, Ok(repo.clone()));
    let log = std::fs::read_to_string(bin.join("git.log")).unwrap();
    assert_eq!(log.lines().count(), 1, "{log}");
    let plain = f.root.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let error = git.toplevel(&plain).await.unwrap_err();
    assert!(
        matches!(
            error,
            WorktreeError::Git {
                step: "rev-parse",
                ..
            }
        ),
        "{error:?}"
    );
}

// ---------------------------------------------------------------------------
// Issue #360: the git calls of the app do not trust repository
// configuration. Each test plants a marker program that writes a file when
// it runs, runs a call of the app, and checks that the file does not exist.

/// The marker programs of one test, in `<root>/markers`.
struct Markers {
    dir: PathBuf,
}

impl Markers {
    fn new(f: &Fixture) -> Self {
        let dir = f.root.join("markers");
        std::fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }

    /// A program `<name>.sh` that appends a line to `<name>.ran`. With
    /// `filter`, it then copies its input to its output, as a filter does.
    fn program(&self, name: &str, filter: bool) -> String {
        self.program_with(name, if filter { "exec cat" } else { "exit 0" })
    }

    /// [`Markers::program`] that then runs `tail`.
    fn program_with(&self, name: &str, tail: &str) -> String {
        let path = self.dir.join(format!("{name}.sh"));
        let ran = self.dir.join(format!("{name}.ran"));
        std::fs::write(
            &path,
            format!("#!/bin/sh\necho \"$*\" >> '{}'\n{tail}\n", ran.display()),
        )
        .unwrap();
        platform::set_mode(&path, 0o755).unwrap();
        // git starts the program with a shell, which reads `\` as an escape
        // character: a Windows path gets `/` between its parts.
        path.to_string_lossy().replace('\\', "/")
    }

    /// A folder of hooks: each hook in `names` runs the marker `name`.
    fn hooks(&self, folder: &str, names: &[&str], name: &str) -> PathBuf {
        let program = self.program(name, false);
        let dir = self.dir.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        for hook in names {
            let path = dir.join(hook);
            std::fs::write(&path, format!("#!/bin/sh\nexec '{program}' {hook}\n")).unwrap();
            platform::set_mode(&path, 0o755).unwrap();
        }
        dir
    }

    /// Deletes each `.ran` file: the set-up of a test can run a marker.
    fn clear(&self) {
        for entry in std::fs::read_dir(&self.dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension() == Some(OsStr::new("ran")) {
                std::fs::remove_file(path).unwrap();
            }
        }
    }

    /// The names of the markers that ran.
    fn ran(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension() == Some(OsStr::new("ran")))
            .map(|path| path.file_stem().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn assert_none_ran(&self, context: &str) {
        assert_eq!(self.ran(), Vec::<String>::new(), "{context}");
    }
}

/// The hooks that the git commands of the app could fire.
const HOOKS: &[&str] = &[
    "post-checkout",
    "post-index-change",
    "reference-transaction",
    "pre-auto-gc",
];

/// Sets the time of each file of a worktree to the year 2000, so that
/// `git status` must read the content of each file again (and runs the clean
/// filter of each file whose attributes name one).
fn touch_old(dir: &Path) {
    // In Rust, not with `find` and `touch`: Windows has other programs with
    // these names. A `.git` entry is not entered, and a link is not followed.
    let old = std::time::UNIX_EPOCH + Duration::from_secs(946_684_800);
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let entry = entry.unwrap();
            if entry.file_name() == ".git" {
                continue;
            }
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                folders.push(entry.path());
            } else if kind.is_file() {
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(entry.path())
                    .unwrap()
                    .set_modified(old)
                    .unwrap();
            }
        }
    }
}

/// The probe of F1 of the review of #333: an agent replaces the `.git` file
/// of its worktree with a git folder whose configuration names a
/// `core.fsmonitor` program. No call runs git in that folder.
#[tokio::test]
async fn a_dot_git_folder_in_place_of_the_link_runs_nothing() {
    let f = Fixture::new().await;
    let markers = Markers::new(&f);
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", Some("main"));
    f.git.ensure(&plan, true).await.unwrap();
    std::fs::remove_file(plan.path.join(".git")).unwrap();
    f.sh(&plan.path, &["init", "-q", "-b", "main"]);
    let program = markers.program("fsmonitor", false);
    f.sh(&plan.path, &["config", "core.fsmonitor", &program]);
    f.sh(
        &plan.path,
        &[
            "config",
            "core.hooksPath",
            &markers.hooks("h", HOOKS, "hook").to_string_lossy(),
        ],
    );
    markers.clear();
    let unsafe_link = |error: WorktreeError| match error {
        WorktreeError::UnsafeGitLink { path, reason } => {
            assert_eq!(path, plan.path);
            assert!(reason.contains(".git folder"), "{reason}");
        }
        error => panic!("not an unsafe link: {error:?}"),
    };
    unsafe_link(f.git.status(&plan).await.unwrap_err());
    unsafe_link(f.git.ensure(&plan, false).await.unwrap_err());
    unsafe_link(f.git.remove(&plan, false).await.unwrap_err());
    unsafe_link(f.git.remove(&plan, true).await.unwrap_err());
    let text = f.git.status(&plan).await.unwrap_err().to_string();
    assert!(text.contains("the app runs no git command"), "{text}");
    assert!(plan.path.join(".git/config").is_file(), "the folder stays");
    markers.assert_none_ran("a call ran a program of the .git folder");
    f.assert_each_run_ended().await;
}

/// A step that plants a hostile `.git` entry. It returns `false` when the
/// system cannot make that entry (Windows: no FIFO, and a symbolic link only
/// with the developer mode).
type Plant = Box<dyn Fn() -> bool>;

/// A symbolic link at `.git`, a FIFO, and a `.git` file that points to the
/// git folder of another worktree, of another repository, or to a folder
/// that is not a worktree folder: each call fails closed.
#[tokio::test]
async fn a_dot_git_link_that_points_elsewhere_fails_closed() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", None);
    let other = f.plan(&repo, "other", None);
    f.git.ensure(&plan, true).await.unwrap();
    f.git.ensure(&other, true).await.unwrap();
    let dot_git = plan.path.join(".git");
    let own = std::fs::read(&dot_git).unwrap();
    let elsewhere = f.repo("elsewhere");
    let other_link = std::fs::read(other.path.join(".git")).unwrap();
    let cases: Vec<(&str, Plant)> = vec![
        ("symbolic link", {
            let (dot_git, target) = (dot_git.clone(), other.path.join(".git"));
            Box::new(move || match platform::symlink(&target, &dot_git) {
                Ok(()) => true,
                Err(error) => {
                    if platform::UNIX_PATHS {
                        panic!("cannot make the link: {error}");
                    }
                    false
                }
            })
        }),
        // A link to a folder, in the form that each user can make (on
        // Windows a junction).
        ("symbolic link", {
            let (dot_git, target) = (dot_git.clone(), repo.join(".git"));
            Box::new(move || {
                platform::dir_link(&target, &dot_git).unwrap();
                true
            })
        }),
        ("not a file", {
            let dot_git = dot_git.clone();
            Box::new(move || {
                // Windows has no FIFO in a folder.
                if !platform::UNIX_PROCESSES {
                    return false;
                }
                let status = std::process::Command::new("mkfifo")
                    .arg(&dot_git)
                    .status()
                    .unwrap();
                assert!(status.success());
                true
            })
        }),
        ("does not point to its own git folder", {
            let dot_git = dot_git.clone();
            Box::new(move || {
                std::fs::write(&dot_git, &other_link).unwrap();
                true
            })
        }),
        ("does not point to its own git folder", {
            let (dot_git, target) = (dot_git.clone(), elsewhere.join(".git"));
            Box::new(move || {
                std::fs::write(&dot_git, format!("gitdir: {}\n", target.display())).unwrap();
                true
            })
        }),
        ("does not point to its own git folder", {
            let (dot_git, target) = (dot_git.clone(), repo.join(".git/worktrees"));
            Box::new(move || {
                std::fs::write(&dot_git, format!("gitdir: {}\n", target.display())).unwrap();
                true
            })
        }),
        ("does not point to its own git folder", {
            let dot_git = dot_git.clone();
            Box::new(move || {
                std::fs::write(&dot_git, "not a link\n").unwrap();
                true
            })
        }),
        // A git folder that is not in `<common dir>/worktrees/`, with a
        // `gitdir` file that points back to the `.git` file.
        ("does not point to its own git folder", {
            let (dot_git, fake) = (dot_git.clone(), f.root.join("fake-git-dir"));
            Box::new(move || {
                std::fs::create_dir_all(&fake).unwrap();
                std::fs::write(fake.join("gitdir"), format!("{}\n", dot_git.display())).unwrap();
                std::fs::write(&dot_git, format!("gitdir: {}\n", fake.display())).unwrap();
                true
            })
        }),
    ];
    // Windows removes a link to a folder as a folder.
    let clear = |path: &Path| {
        std::fs::remove_file(path)
            .or_else(|_| std::fs::remove_dir(path))
            .unwrap();
    };
    for (reason, plant) in cases {
        clear(&dot_git);
        if !plant() {
            if platform::UNIX_PATHS {
                panic!("{reason}: not planted");
            }
            eprintln!("skipped on Windows: {reason}");
            std::fs::write(&dot_git, &own).unwrap();
            continue;
        }
        for result in [
            f.git.status(&plan).await.map(|_| ()),
            f.git.ensure(&plan, false).await,
            f.git.remove(&plan, true).await,
        ] {
            match result {
                Err(WorktreeError::UnsafeGitLink { reason: got, .. }) => {
                    assert!(got.contains(reason), "{got} / {reason}");
                }
                other => panic!("{reason}: {other:?}"),
            }
        }
        assert!(plan.path.is_dir());
    }
    // The link of git again: each call works.
    clear(&dot_git);
    std::fs::write(&dot_git, own).unwrap();
    assert_eq!(f.git.status(&plan).await.unwrap().dirty, Some(false));
    f.git.ensure(&plan, false).await.unwrap();
    f.git.remove(&plan, false).await.unwrap();
    f.assert_each_run_ended().await;
}

/// The second probe of F1: a nested repository in the worktree, added to
/// the index as a gitlink, with a `core.fsmonitor` program and a clean
/// filter in its own configuration. `status` counts the gitlink as a change
/// and runs no command in the nested repository.
#[tokio::test]
async fn a_nested_repository_in_the_worktree_is_never_entered() {
    let f = Fixture::new().await;
    let markers = Markers::new(&f);
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", None);
    f.git.ensure(&plan, true).await.unwrap();
    let sub = plan.path.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    f.sh(&sub, &["init", "-q", "-b", "main"]);
    f.commit(&sub, ".gitattributes", "* filter=nested\n");
    f.sh(
        &sub,
        &[
            "config",
            "core.fsmonitor",
            &markers.program("fsmonitor", false),
        ],
    );
    f.sh(
        &sub,
        &[
            "config",
            "filter.nested.clean",
            &markers.program("clean", true),
        ],
    );
    f.sh(
        &sub,
        &[
            "config",
            "core.hooksPath",
            &markers.hooks("h", HOOKS, "hook").to_string_lossy(),
        ],
    );
    f.sh(&plan.path, &["add", "sub"]);
    touch_old(&plan.path);
    markers.clear();
    let status = f.git.status(&plan).await.unwrap();
    assert_eq!(status.dirty, Some(true), "a staged gitlink is a change");
    assert_eq!(f.git.remove(&plan, false).await, Err(WorktreeError::Dirty));
    markers.assert_none_ran("a call entered the staged nested repository");
    // A committed gitlink: the worktree is clean, but the changes of the
    // nested repository are not known, so a delete needs force.
    f.sh(&plan.path, &["commit", "-q", "-m", "sub"]);
    touch_old(&plan.path);
    markers.clear();
    assert_eq!(f.git.status(&plan).await.unwrap().dirty, Some(false));
    assert_eq!(
        f.git.remove(&plan, false).await,
        Err(WorktreeError::ChangesNotKnown)
    );
    markers.assert_none_ran("a call entered the committed nested repository");
    // An untracked nested repository.
    f.sh(&plan.path, &["rm", "-q", "--cached", "sub"]);
    f.sh(&plan.path, &["commit", "-q", "-m", "no sub"]);
    touch_old(&plan.path);
    markers.clear();
    assert_eq!(f.git.status(&plan).await.unwrap().dirty, Some(true));
    assert_eq!(f.git.remove(&plan, false).await, Err(WorktreeError::Dirty));
    markers.assert_none_ran("a call entered the untracked nested repository");
    f.git.remove(&plan, true).await.unwrap();
    markers.assert_none_ran("remove --force entered the nested repository");
}

/// F2 of the review of #333: the wizard inspects a folder that the user only
/// typed. Its configuration names a program for each mechanism that a
/// `git status` can reach. `inspect` runs none of them.
#[tokio::test]
async fn inspect_runs_no_program_of_the_repository() {
    let f = Fixture::new().await;
    let markers = Markers::new(&f);
    let repo = f.repo("unpacked");
    f.commit(&repo, ".gitattributes", "* filter=evil diff=evil\n");
    f.commit(&repo, "data.txt", "data");
    let config: Vec<(&str, String)> = vec![
        ("core.fsmonitor", markers.program("fsmonitor", false)),
        (
            "core.hooksPath",
            markers
                .hooks("h", HOOKS, "hook")
                .to_string_lossy()
                .into_owned(),
        ),
        ("filter.evil.clean", markers.program("clean", true)),
        ("filter.evil.process", markers.program("process", false)),
        ("filter.evil.required", "true".to_owned()),
        ("diff.evil.textconv", markers.program("textconv", true)),
        ("diff.external", markers.program("external", false)),
        ("core.pager", markers.program("pager", true)),
        ("hook.evil.command", markers.program("config-hook", false)),
        ("hook.evil.event", "post-index-change".to_owned()),
        ("gc.auto", "1".to_owned()),
        ("status.submoduleSummary", "true".to_owned()),
    ];
    for (key, value) in &config {
        f.sh(&repo, &["config", key, value]);
    }
    // The default folder of the hooks too.
    let hooks = markers.hooks("default-hooks", HOOKS, "default-hook");
    for hook in HOOKS {
        std::fs::copy(hooks.join(hook), repo.join(".git/hooks").join(hook)).unwrap();
    }
    touch_old(&repo);
    markers.clear();
    let info = f.git.inspect(&repo).await;
    assert!(info.is_git, "{info:?}");
    assert_eq!(info.error, None);
    assert_eq!(info.branch.as_deref(), Some("main"));
    // The files did not change: with no clean filter, git compares the
    // bytes of each file with the commit.
    assert!(!info.dirty, "{info:?}");
    // Each file has a filter attribute: a change is not known.
    std::fs::write(repo.join("data.txt"), "changed").unwrap();
    let info = f.git.inspect(&repo).await;
    assert!(!info.dirty);
    assert_eq!(info.error.as_deref(), Some(git::UNKNOWN_CHANGES));
    // A new file is a change that no filter explains.
    std::fs::write(repo.join("new.txt"), "new").unwrap();
    let info = f.git.inspect(&repo).await;
    assert!(info.dirty);
    assert_eq!(info.error, None);
    f.git.toplevel(&repo).await.unwrap();
    markers.assert_none_ran("inspect ran a program of the repository");
}

/// A global `core.fsmonitor` and a global hook folder of the user do not run
/// either, and the hooks of the repository of the room do not run at
/// `git worktree add`, `update-ref`, `status` or `git worktree remove`.
#[tokio::test]
async fn no_call_fires_a_hook_or_the_fsmonitor_of_any_configuration() {
    let f = Fixture::new().await;
    let markers = Markers::new(&f);
    let repo = f.repo("repo");
    let plan = f.plan(&repo, "impl", Some("main"));
    // The rest of a first add that stopped: the first start deletes it with
    // `git update-ref -d` (issue #248).
    f.sh(&repo, &["branch", &plan.branch]);
    let global = format!(
        "[core]\n\tfsmonitor = {}\n\thooksPath = {}\n[hook \"global\"]\n\tcommand = {}\n\tevent = post-checkout\n\tevent = reference-transaction\n",
        markers.program("global-fsmonitor", false),
        // A configuration file reads `\` as an escape character: a Windows
        // path gets `/` between its parts, as in `Markers::program`.
        markers
            .hooks("global-hooks", HOOKS, "global-hook")
            .to_string_lossy()
            .replace('\\', "/"),
        markers.program("global-config-hook", false),
    );
    std::fs::write(f.root.join("gitconfig"), global).unwrap();
    f.sh(
        &repo,
        &[
            "config",
            "core.hooksPath",
            &markers
                .hooks("repo-hooks", HOOKS, "repo-hook")
                .to_string_lossy(),
        ],
    );
    f.sh(
        &repo,
        &[
            "config",
            "hook.local.command",
            &markers.program("config-hook", false),
        ],
    );
    for event in HOOKS {
        f.sh(&repo, &["config", "--add", "hook.local.event", event]);
    }
    let hooks = markers.hooks("default-hooks", HOOKS, "default-hook");
    for hook in HOOKS {
        std::fs::copy(hooks.join(hook), repo.join(".git/hooks").join(hook)).unwrap();
    }
    markers.clear();
    f.git.ensure(&plan, true).await.unwrap();
    markers.assert_none_ran("the first start fired a hook");
    assert_eq!(f.current_branch(&plan.path), plan.branch);
    f.commit(&plan.path, "work.txt", "work");
    markers.clear();
    let status = f.git.status(&plan).await.unwrap();
    assert_eq!((status.ahead, status.dirty), (Some(1), Some(false)));
    std::fs::remove_dir_all(&plan.path).unwrap();
    f.git.ensure(&plan, false).await.unwrap();
    f.git.remove(&plan, false).await.unwrap();
    f.git.inspect(&repo).await;
    markers.assert_none_ran("a call fired a hook or a fsmonitor");
    f.assert_each_run_ended().await;
}

/// A filter that changes the content, as git-lfs and git-crypt do (rot13).
const ROT13: &str = "exec tr 'A-Za-z' 'N-ZA-Mn-za-m'";

/// Review of PR #363, P1-1. A content filter of the user changes the bytes
/// of a file. `git worktree add` runs the smudge filter of the user (the
/// checkout needs it), and no other call runs a filter. Each file then
/// differs from its blob when git reads it again with the clean filter off,
/// so a clean worktree gives "not known", not dirty. A real change of a
/// file with no filter attribute still gives dirty.
#[tokio::test]
async fn a_content_filter_gives_unknown_changes_and_never_runs() {
    let f = Fixture::new().await;
    let markers = Markers::new(&f);
    let repo = f.repo("repo");
    let clean = markers.program_with("clean", ROT13);
    let smudge = markers.program_with("smudge", ROT13);
    f.sh(&repo, &["config", "--global", "filter.rot.clean", &clean]);
    f.sh(&repo, &["config", "--global", "filter.rot.smudge", &smudge]);
    f.commit(&repo, ".gitattributes", "*.bin filter=rot\n");
    f.commit(&repo, "data.bin", "secret text");
    assert_eq!(f.sh(&repo, &["show", "HEAD:data.bin"]), "frperg grkg");
    let plan = f.plan(&repo, "impl", None);
    markers.clear();
    f.git.ensure(&plan, true).await.unwrap();
    assert_eq!(markers.ran(), ["smudge"], "the checkout needs the filter");
    assert_eq!(
        std::fs::read_to_string(plan.path.join("data.bin")).unwrap(),
        "secret text"
    );
    touch_old(&plan.path);
    touch_old(&repo);
    markers.clear();
    let status = f.git.status(&plan).await.unwrap();
    assert!(status.exists);
    assert_eq!(
        status.dirty, None,
        "a clean worktree is not known, not dirty"
    );
    // The filter of the global file of the user ran at worktree add.
    assert_eq!(status.unconverted_filters, Vec::<String>::new());
    let info = f.git.inspect(&repo).await;
    assert!(!info.dirty);
    assert_eq!(info.error.as_deref(), Some(git::UNKNOWN_CHANGES));
    assert_eq!(
        f.git.remove(&plan, false).await,
        Err(WorktreeError::ChangesNotKnown)
    );
    // A real change of a file with no filter attribute.
    std::fs::write(plan.path.join("README.md"), "changed").unwrap();
    assert_eq!(f.git.status(&plan).await.unwrap().dirty, Some(true));
    assert_eq!(f.git.remove(&plan, false).await, Err(WorktreeError::Dirty));
    markers.assert_none_ran("a call other than worktree add ran a filter");
    f.git.remove(&plan, true).await.unwrap();
    assert!(!plan.path.exists());
    markers.assert_none_ran("remove ran a filter");
}

/// Review of PR #363, P2-3: `git worktree add` does not run a filter that
/// the configuration of the repository defines (an agent with write access
/// to the git folder could write it). The file stays as its blob.
#[tokio::test]
async fn worktree_add_runs_no_filter_of_the_repository_configuration() {
    let f = Fixture::new().await;
    let markers = Markers::new(&f);
    let repo = f.repo("repo");
    f.commit(&repo, ".gitattributes", "*.bin filter=rot\n");
    f.commit(&repo, "data.bin", "frperg grkg");
    let smudge = markers.program_with("smudge", ROT13);
    f.sh(&repo, &["config", "filter.rot.smudge", &smudge]);
    f.sh(&repo, &["config", "filter.rot.required", "true"]);
    // A filter of the repository that no file uses.
    f.sh(
        &repo,
        &[
            "config",
            "filter.unused.clean",
            &markers.program("unused", true),
        ],
    );
    markers.clear();
    let plan = f.plan(&repo, "impl", None);
    f.git.ensure(&plan, true).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(plan.path.join("data.bin")).unwrap(),
        "frperg grkg"
    );
    // The member card names the filter that the app did not run.
    let status = f.git.status(&plan).await.unwrap();
    assert_eq!(status.unconverted_filters, ["rot"]);
    assert_eq!(status.dirty, Some(false));
    markers.assert_none_ran("worktree add ran a filter of the repository");
}

/// Review round 2 of PR #363, P2-A: more changed paths than one batch of
/// `git check-attr`. Each one is read: a real change of a file with no
/// filter attribute after them still gives dirty, and only filtered paths
/// give "not known".
#[tokio::test]
async fn more_changed_paths_than_one_batch_are_each_checked() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let count = 1201;
    std::fs::write(repo.join(".gitattributes"), "*.bin filter=x\n").unwrap();
    for index in 0..count {
        std::fs::write(repo.join(format!("f{index:04}.bin")), "first").unwrap();
    }
    std::fs::write(repo.join("zz.txt"), "first").unwrap();
    f.sh(&repo, &["add", "-A"]);
    f.sh(&repo, &["commit", "-q", "-m", "many"]);
    let plan = f.plan(&repo, "impl", None);
    f.git.ensure(&plan, true).await.unwrap();
    for index in 0..count {
        std::fs::write(plan.path.join(format!("f{index:04}.bin")), "second").unwrap();
    }
    assert_eq!(f.git.status(&plan).await.unwrap().dirty, None);
    // The last path in the order of git, in the third batch.
    std::fs::write(plan.path.join("zz.txt"), "second").unwrap();
    assert_eq!(f.git.status(&plan).await.unwrap().dirty, Some(true));
}

/// Review of PR #363, P2-1: the remove of a clean worktree makes its own
/// check and then gives git `--force`, so git starts no `status` of its own.
/// That run would get the settings of the repository only, not those of a
/// clean filter in `config.worktree` of the worktree.
#[tokio::test]
async fn remove_starts_no_status_of_git_in_the_worktree() {
    let f = Fixture::new().await;
    let markers = Markers::new(&f);
    let repo = f.repo("repo");
    f.sh(&repo, &["config", "extensions.worktreeConfig", "true"]);
    let plan = f.plan(&repo, "impl", None);
    f.git.ensure(&plan, true).await.unwrap();
    f.sh(
        &plan.path,
        &[
            "config",
            "--worktree",
            "filter.wt.clean",
            &markers.program("clean", true),
        ],
    );
    f.commit(&plan.path, ".gitattributes", "* filter=wt\n");
    touch_old(&plan.path);
    markers.clear();
    assert_eq!(f.git.status(&plan).await.unwrap().dirty, Some(false));
    f.git.remove(&plan, false).await.unwrap();
    assert!(!plan.path.exists());
    markers.assert_none_ran("a remove ran the filter of the worktree");
}

/// The settings of each run also stop a transport: a fetch through the
/// runner of the app (which the app never runs) starts no remote helper and
/// no upload program, also when the configuration allows each protocol.
#[tokio::test]
async fn no_run_can_start_a_transport() {
    let f = Fixture::new().await;
    let markers = Markers::new(&f);
    let repo = f.repo("repo");
    let ext = markers.program("ext", false);
    let upload = markers.program("upload-pack", false);
    let other = f.repo("other");
    let ext_url = format!("ext::{ext} %S");
    let ssh = markers.program("ssh", false);
    let credential = markers.program("credential", false);
    for args in [
        ["remote", "add", "ext", ext_url.as_str()],
        ["remote", "add", "local", other.to_str().unwrap()],
        ["config", "remote.local.uploadpack", upload.as_str(), ""],
        ["config", "protocol.allow", "always", ""],
        ["config", "protocol.ext.allow", "always", ""],
        ["config", "protocol.file.allow", "always", ""],
        ["config", "core.sshCommand", ssh.as_str(), ""],
        ["config", "credential.helper", credential.as_str(), ""],
    ] {
        let args: Vec<&str> = args.into_iter().filter(|arg| !arg.is_empty()).collect();
        f.sh(&repo, &args);
    }
    for remote in ["ext", "local"] {
        let (code, stderr) = git::run_any(&f.git, &repo, &["fetch", remote])
            .await
            .unwrap();
        assert_ne!(code, Some(0), "{remote}: {stderr}");
        assert!(stderr.contains("not allowed"), "{remote}: {stderr}");
    }
    markers.assert_none_ran("a fetch started a program");
}

/// Issue #451: each git run gets the hooks path of `platform::no_hooks_dir`.
/// On Unix that is `/dev/null`. On Windows each run gets its own folder in
/// the private folder of the runner (never `/dev/null`, which Git for
/// Windows reads below its install folder), and the folder is gone after
/// the run.
#[tokio::test]
async fn each_git_run_gets_a_hooks_path_that_holds_no_hook() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let bin = f.fake_git();
    let git = f.runner(&[], Some(&bin));
    let plan = f.plan(&repo, "impl", None);
    git.ensure(&plan, true).await.unwrap();
    git.status(&plan).await.unwrap();
    git.remove(&plan, false).await.unwrap();
    let log = std::fs::read_to_string(bin.join("git.log")).unwrap();
    let fixed = platform::no_hooks_dir(&f.root.join("probe-hooks")).unwrap();
    let mut paths = Vec::new();
    for line in log.lines() {
        let args = line.split('|').next().unwrap();
        let (_, rest) = args.split_once("-c core.hooksPath=").expect(args);
        let end = [" -c ", " -C "]
            .iter()
            .filter_map(|next| rest.find(next))
            .min()
            .expect(args);
        paths.push(PathBuf::from(&rest[..end]));
    }
    assert!(paths.len() > 5, "{log}");
    if fixed.path() == Path::new(platform::NULL_DEVICE) {
        assert!(paths.iter().all(|path| path == fixed.path()), "{paths:?}");
        return;
    }
    drop(fixed);
    let parent = std::env::temp_dir().join(format!("aichatrooms-{}", platform::HOOKS_DIRS));
    assert!(
        platform::is_own_private_dir(&parent),
        "{}",
        parent.display()
    );
    for path in &paths {
        assert_ne!(path, Path::new("/dev/null"));
        assert_eq!(path.parent(), Some(parent.as_path()), "{}", path.display());
        assert!(!path.exists(), "{} stays after the run", path.display());
    }
    let unique: std::collections::BTreeSet<&PathBuf> = paths.iter().collect();
    assert_eq!(unique.len(), paths.len(), "{paths:?}");
}

/// A `git` script that writes the names of its `GIT_*` variables and its
/// `PATH` to `env.log`, then runs the real git.
fn env_git(f: &Fixture) -> PathBuf {
    let bin = f.root.join("env-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\n{{ env | grep '^GIT_' | cut -d= -f1 | sort | tr '\\n' ' '; echo \"|$PATH\"; }} >> \"$0.log\"\nexec '{}' \"$@\"\n",
        f.real_git().display()
    );
    let path = bin.join("git");
    std::fs::write(&path, script).unwrap();
    platform::set_mode(&path, 0o755).unwrap();
    bin
}

/// No `GIT_*` variable of the agent environment reaches git, except the
/// files of the configuration of the user and `GIT_CEILING_DIRECTORIES`,
/// and `PATH` has no relative folder.
#[tokio::test]
async fn a_git_run_gets_no_inherited_git_variable_and_no_relative_path() {
    let f = Fixture::new().await;
    let markers = Markers::new(&f);
    let repo = f.repo("repo");
    let bin = env_git(&f);
    let fsmonitor = format!("'core.fsmonitor={}'", markers.program("fsmonitor", false));
    let external = markers.program("external", false);
    let mut vars = f.vars.clone();
    for (name, value) in [
        ("GIT_CONFIG_PARAMETERS", fsmonitor.as_str()),
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", "core.hooksPath"),
        ("GIT_CONFIG_VALUE_0", "/nonexistent"),
        ("GIT_DIR", "/nonexistent/.git"),
        ("GIT_EXEC_PATH", "/nonexistent"),
        ("GIT_EXTERNAL_DIFF", external.as_str()),
        ("GIT_SSH_COMMAND", external.as_str()),
        ("GIT_TRACE", "/nonexistent/trace"),
        ("GIT_INDEX_FILE", "/nonexistent/index"),
    ] {
        vars.insert(name.into(), value.into());
    }
    // Relative folders before the folder of the script.
    let path = vars.get(OsStr::new("PATH")).cloned().unwrap_or_default();
    let dirs = [
        PathBuf::from("."),
        PathBuf::from("relative/bin"),
        bin.clone(),
    ]
    .into_iter()
    .chain(std::env::split_paths(&path));
    vars.insert("PATH".into(), std::env::join_paths(dirs).unwrap());
    let git = Git::new(
        Arc::new(AgentEnv::from_vars(vars)),
        Arc::clone(&f.manager) as Arc<dyn ProcessSpawner>,
    );
    let plan = f.plan(&repo, "impl", None);
    git.ensure(&plan, true).await.unwrap();
    git.status(&plan).await.unwrap();
    assert!(git.inspect(&repo).await.is_git);
    git.remove(&plan, false).await.unwrap();
    let log = std::fs::read_to_string(bin.join("git.log")).unwrap();
    let mut expected: Vec<&str> = KEPT_GIT_VARS
        .iter()
        .copied()
        .filter(|name| f.vars.contains_key(OsStr::new(name)))
        .chain([
            "GIT_ALLOW_PROTOCOL",
            "GIT_NO_LAZY_FETCH",
            "GIT_TERMINAL_PROMPT",
        ])
        .collect();
    expected.sort_unstable();
    let mut lines = 0;
    for line in log.lines() {
        lines += 1;
        let (names, path) = line.split_once('|').unwrap();
        let names: Vec<&str> = names
            .split_whitespace()
            .filter(|name| *name != "GIT_OPTIONAL_LOCKS")
            .collect();
        assert_eq!(names, expected, "{line}");
        // On Windows the shell of the script shows its `PATH` in its own
        // form: folders that start with `/`, with `:` between them.
        let absolute = if platform::UNIX_PATHS {
            std::env::split_paths(path).all(|dir| dir.is_absolute())
        } else {
            path.split(':').all(|dir| dir.starts_with('/'))
        };
        assert!(absolute, "{path}");
    }
    assert!(lines > 8, "{log}");
    markers.assert_none_ran("an inherited variable ran a program");
}

/// F11 of the review of #333: a base that git could read as an option gives
/// no count and runs no `rev-list`, and the first start refuses it. Each
/// command that takes a ref, a branch or a path gets `--end-of-options`.
#[tokio::test]
async fn a_base_like_an_option_never_reaches_git_and_each_value_follows_end_of_options() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    let bin = f.fake_git();
    let git = f.runner(&[], Some(&bin));
    let good = f.plan(&repo, "impl", Some("main"));
    git.ensure(&good, true).await.unwrap();
    f.commit(&good.path, "one.txt", "one");
    for base in [
        "--all",
        "-h",
        "--output=/tmp/x",
        "main..HEAD",
        "main ",
        "",
        "a\nb",
    ] {
        let plan = WorktreePlan {
            base: Some(base.to_owned()),
            ..good.clone()
        };
        std::fs::remove_file(bin.join("git.log")).unwrap();
        let status = git.status(&plan).await.unwrap();
        assert_eq!(status.ahead, None, "{base:?}");
        let log = std::fs::read_to_string(bin.join("git.log")).unwrap();
        assert!(!log.contains(" rev-list "), "{base:?}: {log}");
        let fresh = f.plan(&repo, "fresh", Some(base));
        let error = git.ensure(&fresh, true).await.unwrap_err();
        assert!(
            error.to_string().contains("is not a commit"),
            "{base:?}: {error}"
        );
    }
    assert_eq!(git.status(&good).await.unwrap().ahead, Some(1));
    // The first start of an add that stopped: `update-ref -d`.
    let stopped = f.plan(&repo, "stopped", None);
    f.sh(&repo, &["branch", &stopped.branch]);
    git.ensure(&stopped, true).await.unwrap();
    git.remove(&good, true).await.unwrap();
    let log = std::fs::read_to_string(bin.join("git.log")).unwrap();
    let mut checked = 0;
    for line in log.lines() {
        let args = line.split('|').next().unwrap();
        let takes_value = [
            " rev-list ",
            " update-ref ",
            " worktree add ",
            " worktree remove ",
            " show-ref ",
            " rev-parse --verify ",
        ]
        .iter()
        .any(|command| args.contains(command));
        if takes_value {
            checked += 1;
            assert!(args.contains(" --end-of-options "), "{line}");
        }
    }
    assert!(checked >= 6, "{log}");
}

/// A worktree whose links git wrote as relative paths
/// (`worktree.useRelativePaths`, git 2.48 and later; older git ignores the
/// setting) passes the check.
#[tokio::test]
async fn a_worktree_with_relative_links_passes_the_check() {
    let f = Fixture::new().await;
    let repo = f.repo("repo");
    f.sh(&repo, &["config", "worktree.useRelativePaths", "true"]);
    let plan = f.plan(&repo, "impl", None);
    f.git.ensure(&plan, true).await.unwrap();
    f.git.ensure(&plan, false).await.unwrap();
    assert_eq!(f.git.status(&plan).await.unwrap().dirty, Some(false));
    f.git.remove(&plan, false).await.unwrap();
}

#[test]
fn neutralize_turns_off_each_filter_and_hook_name() {
    let listing = "local\0core.bare\0global\0filter.lfs.clean\0global\0filter.lfs.smudge\0\
                   local\0filter.a.b.process\0worktree\0filter.w.clean\0system\0filter.s.smudge\0\
                   global\0hook.My.Hook.command\0local\0hook.My.Hook.event\0\
                   local\0hook.pre-commit.enabled\0local\0diff.x.textconv\0local\0filter\0\
                   global\0filter.g.clean\0local\0filter.g.required\0\
                   global\0filter.both.smudge\0local\0filter.both.clean\0";
    let off = |name: &str| {
        ["clean=", "smudge=", "process=", "required=false"]
            .map(|rest| format!("filter.{name}.{rest}"))
    };
    let hooks = ["hook.My.Hook.enabled=false", "hook.My.Hook.event="];
    let mut all: Vec<String> = ["a.b", "both", "g", "lfs", "s", "w"]
        .iter()
        .flat_map(|name| off(name))
        .collect();
    all.extend(hooks.map(str::to_owned));
    assert_eq!(git::neutralize(listing, git::Filters::Off).unwrap(), all);
    // `git worktree add` keeps only the filters of the system and global
    // files of the user. A name that the repository also defines a program
    // for is off; `required` alone runs nothing.
    let mut add: Vec<String> = ["a.b", "both", "w"]
        .iter()
        .flat_map(|name| off(name))
        .collect();
    add.extend(hooks.map(str::to_owned));
    assert_eq!(git::neutralize(listing, git::Filters::User).unwrap(), add);
    // A name that a `-c` setting cannot hold stops the run.
    assert_eq!(
        git::neutralize("local\0filter.a=b.clean\0", git::Filters::Off),
        Err("a=b".to_owned())
    );
    assert_eq!(
        git::neutralize("global\0hook.x\u{FFFD}.command\0", git::Filters::User),
        Err("x\u{FFFD}".to_owned())
    );
}

#[test]
fn attribute_batches_hold_each_path_once_and_stay_small() {
    let short: Vec<String> = (0..1201).map(|index| format!("f{index}")).collect();
    let short: Vec<&str> = short.iter().map(String::as_str).collect();
    let batches = git::attr_batches(&short);
    assert_eq!(
        batches.iter().map(|batch| batch.len()).collect::<Vec<_>>(),
        [500, 500, 201]
    );
    let long = "x".repeat(40 * 1024);
    let paths = [long.as_str(), long.as_str(), "a", long.as_str()];
    let batches = git::attr_batches(&paths);
    assert_eq!(
        batches.iter().map(|batch| batch.len()).collect::<Vec<_>>(),
        [1, 2, 1]
    );
    assert_eq!(batches.concat(), paths);
    assert!(git::attr_batches(&[]).is_empty());
}

#[test]
fn repository_filters_are_the_filters_of_the_repository_scopes() {
    let listing = "global\0filter.lfs.clean\0local\0filter.crypt.smudge\0\
                   worktree\0filter.w.process\0local\0filter.lfs.required\0\
                   system\0filter.s.clean\0local\0core.bare\0";
    let names = git::repository_filters(listing);
    assert_eq!(names.into_iter().collect::<Vec<_>>(), ["crypt", "w"]);
}

#[test]
fn the_status_output_gives_the_paths_that_a_filter_can_explain() {
    assert_eq!(
        git::filter_candidates(" M a.bin\0 M d/b c.bin\0"),
        Some(vec!["a.bin", "d/b c.bin"])
    );
    assert_eq!(git::filter_candidates(""), Some(vec![]));
    for output in [
        "M  a.bin\0",
        "MM a.bin\0",
        "?? new\0",
        " D gone\0",
        "R  new\0old\0",
        " T link\0",
        " M a.bin\0A  b\0",
    ] {
        assert_eq!(git::filter_candidates(output), None, "{output:?}");
    }
    let filtered = git::filtered_paths(
        "a.bin\0filter\0lfs\0b.txt\0filter\0unspecified\0c\0filter\0unset\0d\0filter\0set\0",
    );
    assert_eq!(filtered.into_iter().collect::<Vec<_>>(), ["a.bin", "d"]);
}

#[test]
fn only_branch_names_of_the_app_and_safe_bases_pass() {
    for branch in [
        "aichatrooms/billing-7f8a9b/impl",
        "aichatrooms/x",
        "aichatrooms/a/b-2/c_d.e",
    ] {
        assert!(git::is_app_branch(branch), "{branch}");
    }
    for branch in [
        "main",
        "aichatrooms",
        "aichatrooms/",
        "aichatrooms/-x",
        "aichatrooms/.x",
        "aichatrooms/a..b",
        "aichatrooms/a//b",
        "aichatrooms/a/",
        "aichatrooms/a.lock",
        "aichatrooms/a b",
        "aichatrooms/a:b",
        "-aichatrooms/a",
    ] {
        assert!(!git::is_app_branch(branch), "{branch}");
    }
    for base in ["main", "HEAD", "origin/main", "v1.0", "main~2", "abc123"] {
        assert_eq!(git::checked_base(base), Some(base));
    }
    for base in ["", "-x", "--all", "a..b", "a b", "a\tb", "a\u{7f}"] {
        assert_eq!(git::checked_base(base), None, "{base:?}");
    }
}
