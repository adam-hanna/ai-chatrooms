//! Issue #370: the commands `get_repo_trust` and `set_repo_trust`
//! (`docs/design-m4.md`, section 20.5). The core uses the descriptors of the
//! real factories (the file lists of each driver) and a store in a temporary
//! folder. No CLI runs.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use ai_chatrooms::catalog;
use ai_chatrooms::cli_env::{ProviderOptions, ProviderService};
use ai_chatrooms::commands::{get_repo_trust_with, set_repo_trust_with};
use ai_chatrooms::error::ErrorKind;
use ai_chatrooms::events::{EventSink, RecordingSink};
use ai_chatrooms::hub::{SupervisorLink, spawn_hub};
use ai_chatrooms::model::MemberId;
use ai_chatrooms::process::{ProcessManager, platform};
use ai_chatrooms::state::{Core, CoreParts, app_factories};
use ai_chatrooms::store::{DATABASE_FILE, Store};
use ai_chatrooms::supervisor::supervisor_channel;
use ai_chatrooms::worktree::trust::trust_root;

struct NoLink;

impl SupervisorLink for NoLink {
    fn member_added(&self, _member: MemberId) {}
    fn wake(&self, _member: MemberId) {}
    fn stop_member(&self, _member: MemberId, _end_session: bool) {}
}

/// A core with the real factories and catalog, and no supervisor task.
async fn core(dir: &Path) -> Core {
    let store = Store::open(&dir.join(DATABASE_FILE)).await.unwrap();
    let writer = store.take_hub_writer().unwrap();
    let events: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let (hub, _task) = spawn_hub(writer, store.clone(), Arc::new(NoLink), Arc::clone(&events));
    let (supervisors, _rx) = supervisor_channel();
    let builtin = catalog::builtin().unwrap();
    let factories = app_factories(&builtin).unwrap();
    let providers = ProviderService::start_with(
        factories,
        store.clone(),
        Arc::clone(&events),
        ProcessManager::without_watchdog(store.process_log()),
        ProviderOptions::for_fake_providers(BTreeMap::new(), &[]).with_catalog(builtin),
    )
    .await;
    Core::from_parts(CoreParts::new(
        "test",
        "0",
        store,
        hub,
        supervisors,
        providers,
        events,
    ))
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_new_repository_is_not_trusted_and_lists_the_files_of_each_cli() {
    let dir = tempfile::tempdir().unwrap();
    let real = ai_chatrooms::process::platform::canonicalize(dir.path()).unwrap();
    let core = core(&real.join("data")).await;
    let repo = real.join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("src")).unwrap();

    let info = get_repo_trust_with(&core, text(&repo.join("src")))
        .await
        .unwrap();
    assert_eq!(info.path, text(&repo.join("src")));
    assert_eq!(info.root, Some(text(&repo)));
    assert!(!info.trusted);
    assert_eq!(info.settings, [] as [String; 0]);
    assert_eq!(info.instructions, [] as [String; 0]);

    std::fs::create_dir_all(repo.join(".claude/skills")).unwrap();
    std::fs::write(repo.join(".claude/settings.json"), "{}").unwrap();
    std::fs::create_dir_all(repo.join(".codex")).unwrap();
    std::fs::write(repo.join("AGENTS.md"), "").unwrap();
    std::fs::write(repo.join("CLAUDE.md"), "").unwrap();
    let info = get_repo_trust_with(&core, text(&repo)).await.unwrap();
    assert_eq!(
        info.settings,
        [
            "Claude Code: .claude/settings.json, .claude/skills/",
            "Codex: .codex/"
        ]
    );
    assert_eq!(
        info.instructions,
        ["Claude Code: CLAUDE.md", "Codex: AGENTS.md"]
    );
    core.store().close().await;
}

#[tokio::test]
async fn set_writes_the_record_of_the_root_and_each_folder_of_the_repository_sees_it() {
    let dir = tempfile::tempdir().unwrap();
    let real = ai_chatrooms::process::platform::canonicalize(dir.path()).unwrap();
    let core = core(&real.join("data")).await;
    let repo = real.join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("a/b")).unwrap();

    let info = set_repo_trust_with(&core, text(&repo.join("a")), true)
        .await
        .unwrap();
    assert!(info.trusted);
    assert_eq!(info.root, Some(text(&repo)));
    assert!(core.store().repo_trusted(&text(&repo)).await.unwrap());
    // Each folder of the repository has the same root.
    for folder in [repo.clone(), repo.join("a/b")] {
        assert!(
            get_repo_trust_with(&core, text(&folder))
                .await
                .unwrap()
                .trusted
        );
    }
    // The supervisor finds the same key.
    assert_eq!(trust_root(&repo.join("a/b")).unwrap(), repo);
    // Another repository is not trusted.
    let other = real.join("other");
    std::fs::create_dir_all(&other).unwrap();
    assert!(
        !get_repo_trust_with(&core, text(&other))
            .await
            .unwrap()
            .trusted
    );

    let info = set_repo_trust_with(&core, text(&repo), false)
        .await
        .unwrap();
    assert!(!info.trusted);
    assert!(!core.store().repo_trusted(&text(&repo)).await.unwrap());
    core.store().close().await;
}

#[tokio::test]
async fn a_bad_path_is_refused_and_a_missing_folder_cannot_be_trusted() {
    let dir = tempfile::tempdir().unwrap();
    let real = ai_chatrooms::process::platform::canonicalize(dir.path()).unwrap();
    let core = core(&real.join("data")).await;
    for bad in ["", "relative/path"] {
        let error = get_repo_trust_with(&core, bad.into()).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{bad:?}");
        let error = set_repo_trust_with(&core, bad.into(), true)
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{bad:?}");
    }
    let missing = text(&real.join("missing"));
    let info = get_repo_trust_with(&core, missing.clone()).await.unwrap();
    assert_eq!(info.root, None);
    assert!(!info.trusted);
    let error = set_repo_trust_with(&core, missing.clone(), true)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    // Not trusting a missing folder is no error.
    assert!(
        !set_repo_trust_with(&core, missing, false)
            .await
            .unwrap()
            .trusted
    );
    core.store().close().await;
}

/// Issue #444: a folder that the app cannot read is not a missing folder.
/// Before the fix, the command gave `root: None` with no log, and the room
/// header showed nothing. A folder below a folder with no permissions stands
/// in for a folder that macOS does not let the app read.
#[tokio::test]
async fn a_folder_that_the_app_cannot_read_is_an_error_and_not_a_missing_folder() {
    /// Gives the folder its mode back, also when an assert fails, so that
    /// the temporary folder can go.
    struct Unlock<'a>(&'a Path);
    impl Drop for Unlock<'_> {
        fn drop(&mut self) {
            let _ = platform::set_mode(self.0, 0o755);
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let real = platform::canonicalize(dir.path()).unwrap();
    let core = core(&real.join("data")).await;
    // A path through a file is a missing folder, as before.
    std::fs::write(real.join("file"), "").unwrap();
    let info = get_repo_trust_with(&core, text(&real.join("file/sub")))
        .await
        .unwrap();
    assert_eq!(info.root, None);

    let locked = real.join("locked");
    std::fs::create_dir_all(locked.join("repo/.git")).unwrap();
    platform::set_mode(&locked, 0o000).unwrap();
    let unlock = Unlock(&locked);
    let inside = text(&locked.join("repo"));
    if platform::canonicalize(&inside).is_ok() {
        // Windows keeps the access of the owner, and root passes each mode.
        drop(unlock);
        core.store().close().await;
        eprintln!("skipped: the mode of a folder does not stop this user");
        return;
    }
    let error = get_repo_trust_with(&core, inside.clone())
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Io);
    assert!(
        error.message.starts_with("the app cannot read the folder"),
        "{}",
        error.message
    );
    assert!(!error.message.contains(&inside), "{}", error.message);
    let error = set_repo_trust_with(&core, inside, true).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Io);
    drop(unlock);
    core.store().close().await;
}

/// Review P2-7 and P3: the scan reads each folder from the root down to the
/// folder of the request. A link to the repository, a trailing slash and a
/// subfolder give the key of the repository. A nested clone is its own key.
#[tokio::test]
async fn the_key_and_the_scan_of_links_subfolders_and_nested_clones() {
    let dir = tempfile::tempdir().unwrap();
    let real = ai_chatrooms::process::platform::canonicalize(dir.path()).unwrap();
    let core = core(&real.join("data")).await;
    let repo = real.join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("sub/.codex")).unwrap();
    std::fs::write(repo.join("sub/AGENTS.md"), "").unwrap();
    let info = get_repo_trust_with(&core, text(&repo.join("sub")))
        .await
        .unwrap();
    assert_eq!(info.root, Some(text(&repo)));
    assert_eq!(info.settings, ["Codex: sub/.codex/"]);
    assert_eq!(info.instructions, ["Codex: sub/AGENTS.md"]);

    set_repo_trust_with(&core, text(&repo), true).await.unwrap();
    let link = real.join("link");
    let mut spellings = vec![format!("{}/", text(&repo))];
    // A link to a folder: on Windows a junction, which each user can make.
    platform::dir_link(&repo, &link).unwrap();
    {
        spellings.push(text(&link));
        spellings.push(text(&link.join("sub")));
    }
    for spelling in spellings {
        let info = get_repo_trust_with(&core, spelling.clone()).await.unwrap();
        assert_eq!(info.root, Some(text(&repo)), "{spelling}");
        assert!(info.trusted, "{spelling}");
    }
    // A nested clone in a trusted repository is its own repository.
    let nested = repo.join("vendor").join("lib");
    std::fs::create_dir_all(nested.join(".git")).unwrap();
    let info = get_repo_trust_with(&core, text(&nested)).await.unwrap();
    assert_eq!(info.root, Some(text(&nested)));
    assert!(!info.trusted);
    core.store().close().await;
}

/// Review P3: only the command writes the trust record. No other code of
/// the core calls `Store::set_repo_trust` or writes the table.
#[test]
fn only_the_command_writes_the_trust_record() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut writers = Vec::new();
    let mut stack = vec![src.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            // The code before the test module.
            let code = source.split("#[cfg(test)]").next().unwrap_or("");
            // The path with `/` on each system.
            let file = path
                .strip_prefix(&src)
                .unwrap()
                .iter()
                .map(|part| part.to_str().unwrap())
                .collect::<Vec<_>>()
                .join("/");
            let writes = code.contains(".set_repo_trust(")
                || code.contains("INTO trusted_repos")
                || code.contains("DELETE FROM trusted_repos");
            if writes {
                writers.push(file);
            }
        }
    }
    writers.sort();
    assert_eq!(writers, ["commands/trust.rs", "store/trust.rs"]);
}
