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

use super::git::{EXCLUDE_LINE, add_exclude_line, find_git, parse_worktree_list};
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
        let root = std::fs::canonicalize(dir.path()).unwrap();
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
            Path::new("/usr/bin/git"),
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
    assert_eq!(info.toplevel, None);
    assert!(info.error.is_some());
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
    std::fs::write(&on_path, "#!/bin/sh\n").unwrap();
    // A file that is not executable is skipped.
    assert_eq!(find_git(Some(&path_var), &fallback), Some(fallback.clone()));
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
}

/// The paths of `git worktree list` of a repository.
fn listed(f: &Fixture, repo: &Path) -> Vec<String> {
    f.sh(repo, &["worktree", "list", "--porcelain"])
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(str::to_owned)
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
    assert!(listed(&f, &repo).contains(&user_wt.to_string_lossy().into_owned()));
    // `remove` of a worktree whose folder is gone.
    std::fs::remove_dir_all(&plan.path).unwrap();
    f.git.remove(&plan, false).await.unwrap();
    let paths = listed(&f, &repo);
    assert!(
        paths.contains(&user_wt.to_string_lossy().into_owned()),
        "{paths:?}"
    );
    assert!(
        !paths.contains(&plan.path.to_string_lossy().into_owned()),
        "{paths:?}"
    );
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
    let status = std::process::Command::new("ln")
        .arg("-s")
        .arg(&outside)
        .arg(repo.join(".aichatrooms"))
        .status()
        .unwrap();
    assert!(status.success());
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
fn smudge(f: &Fixture, repo: &Path, command: &str, required: bool) {
    f.sh(repo, &["config", "filter.test.smudge", command]);
    f.sh(
        repo,
        &[
            "config",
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
    assert!(!listed(&f, &repo).contains(&plan.path.to_string_lossy().into_owned()));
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
    assert!(!f.branches(&repo).contains(&plan.branch));
    assert!(!listed(&f, &repo).contains(&plan.path.to_string_lossy().into_owned()));
    smudge(&f, &repo, "cat", true);
    // A half-made folder that git did not remove would give `PathTaken`.
    f.git.ensure(&plan, true).await.unwrap();
    assert_eq!(f.current_branch(&plan.path), plan.branch);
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
/// before the checkout.
async fn wait_for_folder(plan: &WorktreePlan) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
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
