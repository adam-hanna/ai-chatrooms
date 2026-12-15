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
use ai_chatrooms::process::ProcessManager;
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
    let real = std::fs::canonicalize(dir.path()).unwrap();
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
    let real = std::fs::canonicalize(dir.path()).unwrap();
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
    let real = std::fs::canonicalize(dir.path()).unwrap();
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
