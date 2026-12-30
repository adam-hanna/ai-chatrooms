//! Phone issue 3.3: the command `list_folders`, the folder browser of the
//! wizard on the phone (`docs/design-phone.md`, sections 5.4 and 15).
//!
//! Each rule of section 15 has a test here: the roots, the real path (a link
//! out of a root), folders only (no file, no hidden name), 500 folders, the
//! time limit (a read that hangs) and at most 2 reads at the same time. The
//! core uses a store in a temporary folder and a HOME in a temporary folder.
//! No CLI runs.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use ai_chatrooms::catalog;
use ai_chatrooms::cli_env::{ProviderOptions, ProviderService};
use ai_chatrooms::commands::{
    FolderBrowser, FolderPage, FolderQuery, HOME_NAME, MAX_FOLDERS, MAX_READS, NO_PERMISSION,
    OUTSIDE_ROOTS, READ_TIMED_OUT, READS_BUSY, list_folders_in, list_folders_with,
};
use ai_chatrooms::error::{CommandError, ErrorKind};
use ai_chatrooms::events::{EventSink, RecordingSink};
use ai_chatrooms::hub::{HubHandle, SupervisorLink, spawn_hub};
use ai_chatrooms::model::{
    MemberId, ModeratorSettings, NewAgent, NewModerator, NewRoom, PermissionPreset, ProviderId,
    RoomSettings,
};
use ai_chatrooms::process::{ProcessManager, platform};
use ai_chatrooms::state::{Core, CoreParts, app_factories};
use ai_chatrooms::store::{DATABASE_FILE, Store};
use ai_chatrooms::supervisor::supervisor_channel;

struct NoLink;

impl SupervisorLink for NoLink {
    fn member_added(&self, _member: MemberId) {}
    fn wake(&self, _member: MemberId) {}
    fn stop_member(&self, _member: MemberId, _end_session: bool) {}
}

/// A temporary folder with `home/`, the core with `HOME` there, and the hub.
struct Rig {
    dir: tempfile::TempDir,
    core: Core,
    hub: HubHandle,
}

impl Rig {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("home")).unwrap();
        std::fs::create_dir(dir.path().join("data")).unwrap();
        let store = Store::open(&dir.path().join("data").join(DATABASE_FILE))
            .await
            .unwrap();
        let writer = store.take_hub_writer().unwrap();
        let events: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
        let (hub, _task) = spawn_hub(writer, store.clone(), Arc::new(NoLink), Arc::clone(&events));
        let (supervisors, _rx) = supervisor_channel();
        let builtin = catalog::builtin().unwrap();
        let factories = app_factories(&builtin).unwrap();
        let env = BTreeMap::from([(
            OsString::from("HOME"),
            dir.path().join("home").into_os_string(),
        )]);
        let providers = ProviderService::start_with(
            factories,
            store.clone(),
            Arc::clone(&events),
            ProcessManager::without_watchdog(store.process_log()),
            ProviderOptions::for_fake_providers(env, &[]).with_catalog(builtin),
        )
        .await;
        let core = Core::from_parts(CoreParts::new(
            "test",
            "0",
            store,
            hub.clone(),
            supervisors,
            providers,
            events,
        ));
        Self { dir, core, hub }
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    /// The real path of a folder of the rig (macOS: `/private/var`).
    fn real(&self, path: &Path) -> String {
        text(&platform::canonicalize(path).unwrap())
    }

    /// Makes a room with this folder.
    async fn room(&self, name: &str, folder: &Path) {
        self.hub
            .create_room(NewRoom {
                full_auto: false,
                name: name.to_owned(),
                brief: String::new(),
                repo_path: text(folder),
                base_branch: None,
                settings: RoomSettings::default(),
                agents: vec![NewAgent {
                    name: "dev".to_owned(),
                    role: "implementer".to_owned(),
                    about: String::new(),
                    provider: ProviderId::from("fake"),
                    model: None,
                    effort: None,
                    prompt: "Build.".to_owned(),
                    is_moderator: false,
                    worktree: false,
                    permission_preset: PermissionPreset::Ask,
                    context_policy: None,
                    compact_threshold: None,
                }],
                moderator: Some(NewModerator {
                    name: "lead".to_owned(),
                    settings: ModeratorSettings {
                        about: String::new(),
                        provider: ProviderId::from("fake"),
                        model: None,
                        effort: None,
                        prompt: "Moderate.".to_owned(),
                        context_policy: None,
                        compact_threshold: None,
                    },
                }),
            })
            .await
            .unwrap();
    }

    async fn list(&self, path: Option<&Path>) -> Result<FolderPage, CommandError> {
        list_folders_with(
            &self.core,
            FolderQuery {
                path: path.map(text),
            },
        )
        .await
    }
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

fn names(page: &FolderPage) -> Vec<&str> {
    page.folders.iter().map(|item| item.name.as_str()).collect()
}

#[tokio::test]
async fn the_roots_are_the_home_folder_and_the_folder_of_each_room() {
    let rig = Rig::new().await;
    let repo = rig.dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    rig.room("one", &repo).await;
    // A room in the home folder and a room in the same folder add no root.
    rig.room("two", &rig.home()).await;
    rig.room("three", &repo).await;
    // A room whose folder is gone adds no root.
    let gone = rig.dir.path().join("gone");
    std::fs::create_dir(&gone).unwrap();
    rig.room("four", &gone).await;
    std::fs::remove_dir(&gone).unwrap();

    let page = rig.list(None).await.unwrap();
    assert_eq!(page.path, None);
    assert_eq!(page.parent, None);
    assert!(!page.more);
    assert_eq!(names(&page), [HOME_NAME, "repo"]);
    assert_eq!(page.folders[0].path, rig.real(&rig.home()));
    assert!(!page.folders[0].is_git_repo);
    assert_eq!(page.folders[1].path, rig.real(&repo));
    assert!(page.folders[1].is_git_repo);

    // A root is a page with no parent; a folder inside it has the root as
    // its parent.
    std::fs::create_dir(repo.join("src")).unwrap();
    let root = rig.list(Some(&repo)).await.unwrap();
    assert_eq!(root.path.as_deref(), Some(rig.real(&repo).as_str()));
    assert_eq!(root.parent, None);
    let inner = rig.list(Some(&repo.join("src"))).await.unwrap();
    assert_eq!(inner.parent.as_deref(), Some(rig.real(&repo).as_str()));
}

#[tokio::test]
async fn a_path_outside_of_each_root_is_refused() {
    let rig = Rig::new().await;
    let outside = rig.dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    for path in [
        outside.clone(),
        outside.join("missing"),
        rig.dir.path().to_path_buf(),
        rig.home().join(".."),
    ] {
        let error = rig.list(Some(&path)).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{path:?}");
        assert_eq!(error.message, OUTSIDE_ROOTS, "{path:?}");
    }
    // A relative path is refused before any read.
    let error = list_folders_with(
        &rig.core,
        FolderQuery {
            path: Some("home".to_owned()),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    // A folder in a root that does not exist, and a file.
    let error = rig
        .list(Some(&rig.home().join("missing")))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
    std::fs::write(rig.home().join("notes.txt"), "x").unwrap();
    let error = rig
        .list(Some(&rig.home().join("notes.txt")))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
}

#[tokio::test]
async fn a_link_does_not_lead_out_of_a_root() {
    let rig = Rig::new().await;
    let outside = rig.dir.path().join("outside");
    std::fs::create_dir_all(outside.join("secret")).unwrap();
    let inside = rig.home().join("projects");
    std::fs::create_dir_all(inside.join("app")).unwrap();
    platform::dir_link(&outside, &rig.home().join("out")).unwrap();
    platform::dir_link(&inside.join("app"), &rig.home().join("app-link")).unwrap();
    // A link to a file and a broken link are no folders.
    std::fs::write(rig.home().join("file.txt"), "x").unwrap();
    if !platform::symlink_if_possible(&rig.home().join("file.txt"), &rig.home().join("file-link"))
        .unwrap()
    {
        return;
    }
    platform::symlink_if_possible(&rig.dir.path().join("none"), &rig.home().join("broken"))
        .unwrap();

    let page = rig.list(Some(&rig.home())).await.unwrap();
    // Only the link inside the root shows, at its real path.
    assert_eq!(names(&page), ["app-link", "projects"]);
    assert_eq!(page.folders[0].path, rig.real(&inside.join("app")));
    // The path of the link itself leads out of the root: refused.
    let error = rig.list(Some(&rig.home().join("out"))).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    assert_eq!(error.message, OUTSIDE_ROOTS);
    let error = rig
        .list(Some(&rig.home().join("out").join("secret")))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    // A room in the outside folder makes it a root: the link then shows.
    rig.room("outside", &outside).await;
    let page = rig.list(Some(&rig.home())).await.unwrap();
    assert_eq!(names(&page), ["app-link", "out", "projects"]);
}

#[tokio::test]
async fn a_page_has_folders_only_with_no_hidden_name() {
    let rig = Rig::new().await;
    for name in ["Beta", "alpha", ".hidden", ".git", "gamma"] {
        std::fs::create_dir(rig.home().join(name)).unwrap();
    }
    std::fs::create_dir(rig.home().join("gamma").join(".git")).unwrap();
    std::fs::write(rig.home().join("readme.md"), "x").unwrap();
    std::fs::write(rig.home().join(".profile"), "x").unwrap();

    let page = rig.list(Some(&rig.home())).await.unwrap();
    // Sorted by name, with no regard to the case.
    assert_eq!(names(&page), ["alpha", "Beta", "gamma"]);
    assert!(!page.more);
    // The home folder has a `.git` folder: the page does not show it, and
    // the root of a repository is marked.
    assert!(!page.folders[0].is_git_repo);
    assert!(page.folders[2].is_git_repo);
    // A hidden folder can still be opened by its path: it is inside a root.
    let hidden = rig.list(Some(&rig.home().join(".hidden"))).await.unwrap();
    assert!(hidden.folders.is_empty());
}

#[tokio::test]
async fn a_page_has_at_most_500_folders() {
    let rig = Rig::new().await;
    let many = rig.home().join("many");
    for index in 0..=MAX_FOLDERS {
        std::fs::create_dir_all(many.join(format!("f{index:04}"))).unwrap();
    }
    assert_eq!(MAX_FOLDERS, 500);
    let page = rig.list(Some(&many)).await.unwrap();
    assert_eq!(page.folders.len(), MAX_FOLDERS);
    assert!(page.more);
    assert_eq!(page.folders[0].name, "f0000");
    assert_eq!(page.folders[MAX_FOLDERS - 1].name, "f0499");
    // At exactly 500 the page has each one, with no `more`.
    std::fs::remove_dir(many.join("f0500")).unwrap();
    let page = rig.list(Some(&many)).await.unwrap();
    assert_eq!(page.folders.len(), MAX_FOLDERS);
    assert!(!page.more);
    // Files and hidden folders do not count.
    std::fs::write(many.join("a-file"), "x").unwrap();
    std::fs::create_dir(many.join(".x")).unwrap();
    let page = rig.list(Some(&many)).await.unwrap();
    assert!(!page.more);
}

#[cfg(unix)]
#[tokio::test]
async fn a_folder_that_the_app_cannot_read_gives_a_sentence() {
    use std::os::unix::fs::PermissionsExt as _;
    let rig = Rig::new().await;
    let closed = rig.home().join("closed");
    std::fs::create_dir(&closed).unwrap();
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
    let result = rig.list(Some(&closed)).await;
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700)).unwrap();
    let error = result.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Io);
    assert_eq!(error.message, NO_PERMISSION);
}

/// The longest wait at a [`Gate`].
const GATE_CAP: Duration = Duration::from_secs(10);

/// A gate that a hook waits at until the test opens it. The test holds an
/// [`OpenOnDrop`], so a failed assertion also opens it.
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    changed: Condvar,
    waiting: Mutex<usize>,
}

impl Gate {
    /// Waits until the gate opens, at most [`GATE_CAP`]: a failed test must
    /// not keep a blocking thread for ever (the runtime waits for it).
    fn wait(&self) {
        *self.waiting.lock().unwrap() += 1;
        let open = self.open.lock().unwrap();
        let _unused = self
            .changed
            .wait_timeout_while(open, GATE_CAP, |open| !*open)
            .unwrap();
    }

    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.changed.notify_all();
    }

    fn waiting(&self) -> usize {
        *self.waiting.lock().unwrap()
    }
}

/// Opens the gate when the test ends, also after a failed assertion.
struct OpenOnDrop(Arc<Gate>);

impl Drop for OpenOnDrop {
    fn drop(&mut self) {
        self.0.open();
    }
}

/// A browser with a short limit whose reads of a path that ends with
/// `hang` wait at the gate.
fn hanging_browser(limit: Duration, gate: &Arc<Gate>) -> FolderBrowser {
    let gate = Arc::clone(gate);
    FolderBrowser::new(limit).with_hook(Arc::new(move |path: Option<&str>| {
        if path.is_some_and(|path| path.ends_with("hang")) {
            gate.wait();
        }
    }))
}

async fn list_in(
    rig: &Rig,
    browser: &FolderBrowser,
    path: &Path,
) -> Result<FolderPage, CommandError> {
    list_folders_in(
        &rig.core,
        browser,
        FolderQuery {
            path: Some(text(path)),
        },
    )
    .await
}

#[tokio::test]
async fn a_read_that_hangs_ends_at_the_time_limit_and_keeps_its_place() {
    let rig = Rig::new().await;
    std::fs::create_dir(rig.home().join("hang")).unwrap();
    let gate = Arc::new(Gate::default());
    let _open = OpenOnDrop(Arc::clone(&gate));
    let limit = Duration::from_millis(300);
    let browser = hanging_browser(limit, &gate);

    let started = tokio::time::Instant::now();
    let error = list_in(&rig, &browser, &rig.home().join("hang"))
        .await
        .unwrap_err();
    let took = started.elapsed();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert_eq!(error.message, READ_TIMED_OUT);
    assert!(took >= limit, "{took:?}");
    assert!(took < limit * 5, "{took:?}");
    // The read still runs, and it keeps its place.
    assert_eq!(browser.free_places(), MAX_READS - 1);
    gate.open();
    for _ in 0..200 {
        if browser.free_places() == MAX_READS {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(browser.free_places(), MAX_READS);
    // The real browser has the limit of the design.
    assert_eq!(ai_chatrooms::commands::READ_LIMIT, Duration::from_secs(5));
}

#[tokio::test]
async fn at_most_two_reads_run_at_the_same_time() {
    let rig = Rig::new().await;
    std::fs::create_dir(rig.home().join("hang")).unwrap();
    std::fs::create_dir(rig.home().join("quick")).unwrap();
    let gate = Arc::new(Gate::default());
    let _open = OpenOnDrop(Arc::clone(&gate));
    let limit = Duration::from_millis(300);
    let browser = hanging_browser(limit, &gate);
    assert_eq!(MAX_READS, 2);

    // Two reads that hang take each place, also after their time limit.
    for _ in 0..MAX_READS {
        let error = list_in(&rig, &browser, &rig.home().join("hang"))
            .await
            .unwrap_err();
        assert_eq!(error.message, READ_TIMED_OUT);
    }
    assert_eq!(gate.waiting(), MAX_READS);
    assert_eq!(browser.free_places(), 0);
    // A third read does not start: it waits for a place until the limit.
    let error = list_in(&rig, &browser, &rig.home().join("quick"))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert_eq!(error.message, READS_BUSY);
    assert_eq!(gate.waiting(), MAX_READS);
    // When the reads end, a read runs again.
    gate.open();
    let mut tries = 0;
    let page = loop {
        match list_in(&rig, &browser, &rig.home().join("quick")).await {
            Ok(page) => break page,
            Err(error) => assert_eq!(error.message, READS_BUSY),
        }
        tries += 1;
        assert!(tries < 20, "no place came free");
    };
    assert!(page.folders.is_empty());
}
