//! Tests of the worktree manager (issue #216). Each test makes throwaway git
//! repositories in a temporary folder, with a throwaway `HOME`,
//! `GIT_CONFIG_NOSYSTEM=1` and an empty `GIT_CONFIG_GLOBAL`, so that the git
//! configuration of the user has no effect.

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
        let mut git_vars = vars.clone();
        for (name, value) in extra {
            git_vars.insert(name.into(), value.into());
        }
        let git = Git::new(
            Arc::new(AgentEnv::from_vars(git_vars)),
            Arc::clone(&manager) as Arc<dyn ProcessSpawner>,
        );
        Self {
            _dir: dir,
            root,
            vars,
            store,
            manager,
            git,
        }
    }

    /// Runs git directly (not through the manager), for the set-up and the
    /// checks of a test. Returns stdout.
    fn sh(&self, dir: &Path, args: &[&str]) -> String {
        let program = find_git(
            self.vars.get(OsStr::new("PATH")).map(OsString::as_os_str),
            Path::new("/usr/bin/git"),
        )
        .expect("git for the tests");
        let output = std::process::Command::new(program)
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
    f.sh(&repo, &["branch", &plan.branch]);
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
}
