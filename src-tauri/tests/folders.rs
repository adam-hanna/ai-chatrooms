//! Phone issue 3.3: the command `list_folders`, the folder browser of the
//! wizard on the phone (`docs/design-phone.md`, sections 5.4 and 15).
//!
//! Each rule of section 15 has a test here: the roots, the check by text
//! before any read, one answer for each path outside of the roots, the real
//! path (a link out of a root), folders only (no file, no hidden folder), 500
//! folders, the git mark (none in the folders of the home page), the time
//! limits (a read and a root that hang), at most 2 reads at the same time
//! and one read for each folder. The core uses a store in a temporary folder and a HOME in a
//! temporary folder. No CLI runs.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use ai_chatrooms::catalog;
use ai_chatrooms::cli_env::{ProviderOptions, ProviderService};
use ai_chatrooms::commands::{
    FOLDER_CHANGED, FolderBrowser, FolderPage, FolderQuery, HIDDEN_PATH, HOME_NAME, MAX_FOLDERS,
    MAX_READS, NOT_ABSOLUTE, OUTSIDE_ROOTS, READ_LIMIT, READ_TIMED_OUT, READS_BUSY, ROOT_LIMIT,
    ROOT_TIMED_OUT, list_folders_in, list_folders_with,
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

/// A temporary folder with `home/`, the core with `HOME` there, the hub,
/// and a browser of its own: the tests run at the same time, and the browser
/// of the app has only 2 places.
struct Rig {
    dir: tempfile::TempDir,
    core: Core,
    hub: HubHandle,
    browser: FolderBrowser,
}

impl Rig {
    async fn new() -> Self {
        Self::with_home(true).await
    }

    /// A rig whose environment names the home folder, or names none.
    async fn with_home(home: bool) -> Self {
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
        let mut env = BTreeMap::new();
        if home {
            env.insert(
                OsString::from("HOME"),
                dir.path().join("home").into_os_string(),
            );
        }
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
        Self {
            dir,
            core,
            hub,
            browser: FolderBrowser::new(READ_LIMIT),
        }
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
        list_folders_in(
            &self.core,
            &self.browser,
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

/// Tells the system to hide `path` (the hidden flag of macOS, the hidden
/// attribute of Windows). `false`: the system has no such mark (Linux).
fn hide(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("/usr/bin/chflags")
            .arg("hidden")
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success());
        true
    }
    #[cfg(windows)]
    {
        let status = std::process::Command::new("attrib")
            .arg("+h")
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success());
        true
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = path;
        false
    }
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

    // The list of the roots of the browser of the app takes no place.
    let page = list_folders_with(&rig.core, FolderQuery { path: None })
        .await
        .unwrap();
    assert_eq!(page, rig.list(None).await.unwrap());
    assert_eq!(page.path, None);
    assert_eq!(page.parent, None);
    assert_eq!(page.is_git_repo, None);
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
    assert_eq!(root.is_git_repo, Some(true));
    let inner = rig.list(Some(&repo.join("src"))).await.unwrap();
    assert_eq!(inner.parent.as_deref(), Some(rig.real(&repo).as_str()));
    assert_eq!(inner.is_git_repo, Some(false));
    // The folder of a room that is gone is outside of each root.
    let error = rig.list(Some(&gone)).await.unwrap_err();
    assert_eq!(error.message, OUTSIDE_ROOTS);
}

#[tokio::test]
async fn with_no_home_folder_the_roots_are_the_room_folders_only() {
    let rig = Rig::with_home(false).await;
    let repo = rig.dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    // The first room is the folder that would be the home folder: it keeps
    // its own name.
    rig.room("one", &rig.home()).await;
    rig.room("two", &repo).await;
    let page = rig.list(None).await.unwrap();
    assert_eq!(names(&page), ["home", "repo"]);
    assert!(!names(&page).contains(&HOME_NAME));
    // With no room, the list is empty.
    let empty = Rig::with_home(false).await;
    assert!(empty.list(None).await.unwrap().folders.is_empty());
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
    // A relative path is refused before any read, with its own sentence.
    for relative in ["home", "./home", ""] {
        let error = list_folders_with(
            &rig.core,
            FolderQuery {
                path: Some(relative.to_owned()),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{relative:?}");
        assert_eq!(error.message, NOT_ABSOLUTE, "{relative:?}");
    }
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
    // `..` is removed by text: a way out and back in opens the folder.
    std::fs::create_dir(rig.home().join("projects")).unwrap();
    let page = rig
        .list(Some(
            &rig.home()
                .join("..")
                .join("home")
                .join(".")
                .join("projects"),
        ))
        .await
        .unwrap();
    assert_eq!(
        page.path.as_deref(),
        Some(rig.real(&rig.home().join("projects")).as_str())
    );
}

/// The review of PR #608 (P2-1): the answer for a path outside of the roots
/// does not tell if the path exists, if it is a file, or if a folder on the
/// way cannot be read.
#[tokio::test]
async fn each_path_outside_of_the_roots_gets_one_answer() {
    let rig = Rig::new().await;
    let outside = rig.dir.path().join("outside");
    std::fs::create_dir_all(outside.join("exists")).unwrap();
    std::fs::write(outside.join("file.txt"), "x").unwrap();
    platform::dir_link(&outside, &rig.home().join("out")).unwrap();
    let up = rig.home().join("..").join("outside");
    let out = rig.home().join("out");
    let mut paths = vec![
        up.join("exists"),
        up.join("missing"),
        up.join("file.txt"),
        up.join("missing").join("deeper"),
        out.clone(),
        out.join("exists"),
        out.join("missing"),
        out.join("file.txt"),
        out.join("missing").join("deeper"),
    ];
    // A broken link and a link to a missing folder outside.
    if platform::symlink_if_possible(&outside.join("none"), &rig.home().join("broken")).unwrap() {
        paths.push(rig.home().join("broken"));
        paths.push(rig.home().join("broken").join("deeper"));
    }
    #[cfg(unix)]
    let closed = {
        use std::os::unix::fs::PermissionsExt as _;
        let closed = outside.join("closed");
        std::fs::create_dir_all(closed.join("inner")).unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        paths.push(up.join("closed").join("inner"));
        paths.push(out.join("closed").join("inner"));
        paths.push(out.join("closed").join("missing"));
        closed
    };
    let mut answers = Vec::new();
    for path in &paths {
        answers.push((path.clone(), rig.list(Some(path)).await));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    for (path, answer) in answers {
        let error = answer.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{path:?}");
        assert_eq!(error.message, OUTSIDE_ROOTS, "{path:?}");
    }
}

/// The review of PR #608 (P2-2): a path that is not under a root by its text
/// is refused before any call of the file system, so the page read never
/// starts for it.
#[tokio::test]
async fn a_path_outside_of_the_roots_is_refused_by_its_text_before_any_read() {
    let rig = Rig::new().await;
    let outside = rig.dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let reads = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = Arc::clone(&reads);
    let browser = FolderBrowser::new(Duration::from_secs(5)).with_hook(Arc::new(
        move |path: Option<&str>| {
            seen.lock()
                .unwrap()
                .push(path.unwrap_or_default().to_owned());
        },
    ));
    for path in [
        outside.clone(),
        outside.join("missing"),
        rig.home().join("..").join("outside"),
        rig.home().join("..").join("..").join("..").join("x"),
        rig.home().join(".hidden"),
        rig.home().join(".hidden").join("inner"),
    ] {
        let error = list_in(&rig, &browser, &path).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{path:?}");
    }
    assert!(reads.lock().unwrap().is_empty(), "{:?}", reads.lock());
    assert_eq!(browser.free_places(), MAX_READS);
    // A path under a root starts a read.
    list_in(&rig, &browser, &rig.home()).await.unwrap();
    assert_eq!(reads.lock().unwrap().len(), 1);
}

/// The review of PR #608 (P2-2): on Windows a network path, a device path and
/// a device name are refused by the text, also under a root. The rule is a
/// function of the text, so it is tested on each system.
#[test]
fn the_network_and_device_paths_of_windows_are_refused_by_their_text() {
    for refused in [
        r"\\host\share\folder",
        r"//host/share/folder",
        r"\\?\C:\Users\me",
        r"\\?\UNC\host\share",
        r"\\.\pipe\name",
        r"\\.\C:",
        r"//?/C:/Users/me",
        r"//./C:",
        r"\??\C:\Users\me",
        r"C:\Users\me\CON",
        r"C:\Users\me\con",
        r"C:\Users\me\nul.txt",
        r"C:\Users\me\NUL\inner",
        r"C:\Users\me\COM1",
        r"C:\Users\me\lpt9.log",
        r"C:\Users\me\COM¹",
        r"C:\Users\me\CONIN$",
        r"C:\Users\me\conout$",
        r"C:\Users\me\AUX .txt",
        r"C:\Users\me\folder.",
        r"C:\Users\me\folder ",
        r"C:\Users\me\folder:stream",
        r"C:/Users/me/PRN",
    ] {
        assert!(
            platform::windows_path_is_remote_or_device(refused),
            "{refused}"
        );
    }
    for allowed in [
        r"C:\",
        r"C:\Users\me",
        r"C:\Users\me\project",
        r"C:\Users\me\console",
        r"C:\Users\me\COM10",
        r"C:\Users\me\conx",
        r"D:\work\nul-test",
        r"C:\Users\me\.hidden",
        r"C:\Users\me\..\me",
        r"C:/Users/me/project",
    ] {
        assert!(
            !platform::windows_path_is_remote_or_device(allowed),
            "{allowed}"
        );
    }
    // The target of a link: the system writes a local target with a prefix.
    for local in [r"\??\C:\Users\me\app", r"\\?\C:\Users\me\app", r"..\app"] {
        assert!(
            !platform::windows_link_target_is_remote_or_device(local),
            "{local}"
        );
    }
    for remote in [
        r"\??\UNC\host\share",
        r"\\?\UNC\host\share",
        r"\\host\share",
        r"\??\Volume{0}\x",
        r"\\.\pipe\name",
        r"\??\C:\Users\me\NUL",
    ] {
        assert!(
            platform::windows_link_target_is_remote_or_device(remote),
            "{remote}"
        );
    }
    // A local path of this system is never refused by the text.
    assert!(!platform::path_is_remote_or_device(
        &std::env::temp_dir().join("folder")
    ));
}

#[tokio::test]
async fn a_link_does_not_lead_out_of_a_root() {
    let rig = Rig::new().await;
    let outside = rig.dir.path().join("outside");
    std::fs::create_dir_all(outside.join("secret")).unwrap();
    let inside = rig.home().join("projects");
    std::fs::create_dir_all(inside.join("app")).unwrap();
    // `dir_link` makes a junction on Windows: these checks run on each
    // system.
    platform::dir_link(&outside, &rig.home().join("out")).unwrap();
    platform::dir_link(&inside.join("app"), &rig.home().join("app-link")).unwrap();
    std::fs::write(rig.home().join("file.txt"), "x").unwrap();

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
    assert_eq!(error.message, OUTSIDE_ROOTS);
    // A link to a hidden folder inside the root does not show.
    std::fs::create_dir(rig.home().join(".config")).unwrap();
    platform::dir_link(&rig.home().join(".config"), &rig.home().join("config-link")).unwrap();
    let page = rig.list(Some(&rig.home())).await.unwrap();
    assert_eq!(names(&page), ["app-link", "projects"]);
    // A room in the outside folder makes it a root: the link then shows.
    rig.room("outside", &outside).await;
    let page = rig.list(Some(&rig.home())).await.unwrap();
    assert_eq!(names(&page), ["app-link", "out", "projects"]);

    // A link to a file and a broken link are no folders. Windows with no
    // developer mode cannot make such a link: the part ends there.
    if !platform::symlink_if_possible(&rig.home().join("file.txt"), &rig.home().join("file-link"))
        .unwrap()
    {
        return;
    }
    platform::symlink_if_possible(&rig.dir.path().join("none"), &rig.home().join("broken"))
        .unwrap();
    let page = rig.list(Some(&rig.home())).await.unwrap();
    assert_eq!(names(&page), ["app-link", "out", "projects"]);
}

#[tokio::test]
async fn a_page_has_folders_only_with_no_hidden_folder() {
    let rig = Rig::new().await;
    for name in ["Beta", "alpha", ".hidden", ".git", "gamma"] {
        std::fs::create_dir(rig.home().join(name)).unwrap();
    }
    std::fs::create_dir(rig.home().join(".hidden").join("inner")).unwrap();
    std::fs::write(rig.home().join("readme.md"), "x").unwrap();
    std::fs::write(rig.home().join(".profile"), "x").unwrap();

    let page = rig.list(Some(&rig.home())).await.unwrap();
    // Sorted by name, with no regard to the case.
    assert_eq!(names(&page), ["alpha", "Beta", "gamma"]);
    assert!(!page.more);
    // The home folder has a `.git` folder: the page does not show it, and
    // the page itself is marked.
    assert_eq!(page.is_git_repo, Some(true));
    // What the browser does not show, it does not open.
    for path in [
        rig.home().join(".hidden"),
        rig.home().join(".hidden").join("inner"),
        rig.home().join(".hidden").join("missing"),
    ] {
        let error = rig.list(Some(&path)).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{path:?}");
        assert_eq!(error.message, HIDDEN_PATH, "{path:?}");
    }
    // A room inside a hidden folder is a root: it opens, and its step up
    // goes to the list of the roots.
    let room = rig.home().join(".hidden").join("inner");
    std::fs::create_dir(room.join("src")).unwrap();
    rig.room("inner", &room).await;
    let page = rig.list(Some(&room)).await.unwrap();
    assert_eq!(names(&page), ["src"]);
    assert_eq!(page.parent, None);
    let src = rig.list(Some(&room.join("src"))).await.unwrap();
    assert_eq!(src.parent.as_deref(), Some(rig.real(&room).as_str()));
}

/// The review of PR #608 (P3-1): a folder that the system hides does not
/// show, and the browser does not open it or a folder inside it.
#[tokio::test]
async fn a_folder_that_the_system_hides_does_not_show_and_does_not_open() {
    let rig = Rig::new().await;
    std::fs::create_dir_all(rig.home().join("flagged").join("inner")).unwrap();
    std::fs::create_dir(rig.home().join("shown")).unwrap();
    if !hide(&rig.home().join("flagged")) {
        return;
    }
    let page = rig.list(Some(&rig.home())).await.unwrap();
    assert_eq!(names(&page), ["shown"]);
    for path in [
        rig.home().join("flagged"),
        rig.home().join("flagged").join("inner"),
    ] {
        let error = rig.list(Some(&path)).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{path:?}");
        assert_eq!(error.message, HIDDEN_PATH, "{path:?}");
    }
}

/// The review of PR #608 (P2-4): the page of the home folder looks into none
/// of its folders (macOS can ask at the computer for Desktop, Documents and
/// Downloads). The mark comes when the user opens the folder. Each other
/// page marks its folders, also a worktree with a `.git` file.
#[tokio::test]
async fn the_page_of_the_home_folder_looks_into_none_of_its_folders() {
    let rig = Rig::new().await;
    std::fs::create_dir_all(rig.home().join("repo").join(".git")).unwrap();
    let projects = rig.home().join("projects");
    std::fs::create_dir_all(projects.join("app").join(".git")).unwrap();
    std::fs::create_dir_all(projects.join("worktree")).unwrap();
    std::fs::write(projects.join("worktree").join(".git"), "gitdir: x").unwrap();
    std::fs::create_dir_all(projects.join("plain")).unwrap();

    let home = rig.list(Some(&rig.home())).await.unwrap();
    assert_eq!(names(&home), ["projects", "repo"]);
    assert!(home.folders.iter().all(|folder| !folder.is_git_repo));
    assert_eq!(home.is_git_repo, Some(false));
    // Opened, the folder has its mark.
    let repo = rig.list(Some(&rig.home().join("repo"))).await.unwrap();
    assert_eq!(repo.is_git_repo, Some(true));
    // Another page marks its folders: a `.git` folder and a `.git` file.
    let page = rig.list(Some(&projects)).await.unwrap();
    assert_eq!(names(&page), ["app", "plain", "worktree"]);
    let marks: Vec<bool> = page
        .folders
        .iter()
        .map(|folder| folder.is_git_repo)
        .collect();
    assert_eq!(marks, [true, false, true]);
    let worktree = rig.list(Some(&projects.join("worktree"))).await.unwrap();
    assert_eq!(worktree.is_git_repo, Some(true));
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
    use ai_chatrooms::commands::NO_PERMISSION;
    use std::os::unix::fs::PermissionsExt as _;
    let rig = Rig::new().await;
    let closed = rig.home().join("closed");
    std::fs::create_dir_all(closed.join("inner")).unwrap();
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
    let result = rig.list(Some(&closed)).await;
    // Inside a root, a folder below a folder that the app cannot read gives
    // the same sentence.
    let below = rig.list(Some(&closed.join("inner"))).await;
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700)).unwrap();
    for error in [result.unwrap_err(), below.unwrap_err()] {
        assert_eq!(error.kind, ErrorKind::Io);
        assert_eq!(error.message, NO_PERMISSION);
    }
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

async fn roots_in(rig: &Rig, browser: &FolderBrowser) -> FolderPage {
    list_folders_in(&rig.core, browser, FolderQuery { path: None })
        .await
        .unwrap()
}

/// The review of PR #608 (P3-5): a folder that changes into a link between
/// the check and the read gives no page of the target.
#[tokio::test]
async fn a_folder_that_changes_into_a_link_during_the_read_gives_no_page() {
    let rig = Rig::new().await;
    let outside = rig.dir.path().join("outside");
    std::fs::create_dir_all(outside.join("secret")).unwrap();
    let flip = rig.home().join("flip");
    std::fs::create_dir_all(flip.join("own")).unwrap();
    let (home, target) = (rig.home(), outside.clone());
    let browser = FolderBrowser::new(Duration::from_secs(5)).with_checked_hook(Arc::new(
        move |path: Option<&str>| {
            if path.is_some_and(|path| path.ends_with("flip")) {
                std::fs::rename(home.join("flip"), home.join("flip-old")).unwrap();
                platform::dir_link(&target, &home.join("flip")).unwrap();
            }
        },
    ));
    let error = list_in(&rig, &browser, &flip).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert_eq!(error.message, FOLDER_CHANGED);
    // The next read sees the link: outside of each root.
    let error = rig.list(Some(&flip)).await.unwrap_err();
    assert_eq!(error.message, OUTSIDE_ROOTS);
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
    // The real browser has the limits of the design.
    assert_eq!(READ_LIMIT, Duration::from_secs(5));
    assert_eq!(ROOT_LIMIT, Duration::from_secs(2));
    assert!(READ_TIMED_OUT.contains("5 s"));
    assert!(ROOT_TIMED_OUT.contains("2 s"));
}

#[tokio::test]
async fn at_most_two_reads_run_at_the_same_time_and_a_third_is_refused_at_once() {
    let rig = Rig::new().await;
    std::fs::create_dir_all(rig.home().join("one").join("hang")).unwrap();
    std::fs::create_dir_all(rig.home().join("two").join("hang")).unwrap();
    std::fs::create_dir(rig.home().join("quick")).unwrap();
    let gate = Arc::new(Gate::default());
    let _open = OpenOnDrop(Arc::clone(&gate));
    let limit = Duration::from_secs(1);
    let browser = hanging_browser(limit, &gate);
    assert_eq!(MAX_READS, 2);

    // Two reads of two folders that hang take each place, also after their
    // time limit.
    for folder in ["one", "two"] {
        let error = list_in(&rig, &browser, &rig.home().join(folder).join("hang"))
            .await
            .unwrap_err();
        assert_eq!(error.message, READ_TIMED_OUT);
    }
    assert_eq!(gate.waiting(), MAX_READS);
    assert_eq!(browser.free_places(), 0);
    // A third read does not start, and does not wait for a place.
    let started = tokio::time::Instant::now();
    let error = list_in(&rig, &browser, &rig.home().join("quick"))
        .await
        .unwrap_err();
    let took = started.elapsed();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert_eq!(error.message, READS_BUSY);
    assert!(took < limit / 2, "{took:?}");
    assert_eq!(gate.waiting(), MAX_READS);
    // A try of a folder whose read runs needs no place: it waits for that read.
    let error = list_in(&rig, &browser, &rig.home().join("one").join("hang"))
        .await
        .unwrap_err();
    assert_eq!(error.message, READ_TIMED_OUT);
    assert_eq!(gate.waiting(), MAX_READS);
    // The list of the roots takes no place: it still answers.
    let roots = roots_in(&rig, &browser).await;
    assert_eq!(names(&roots), [HOME_NAME]);
    // When the reads end, a read runs again.
    gate.open();
    let mut tries = 0;
    let page = loop {
        match list_in(&rig, &browser, &rig.home().join("quick")).await {
            Ok(page) => break page,
            Err(error) => assert_eq!(error.message, READS_BUSY),
        }
        tries += 1;
        assert!(tries < 200, "no place came free");
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(page.folders.is_empty());
}

/// Verify round 2 of PR #608 (P2): the user opens a folder that hangs (macOS
/// asks at the computer, and nobody is there), and tries it again after the
/// time limit. The second call waits for the same read and takes no place,
/// so another folder still opens. When the read ends, both calls of the
/// folder that are still waiting get its page.
#[tokio::test]
async fn a_folder_that_hangs_keeps_one_place_when_the_user_tries_it_again() {
    let rig = Rig::new().await;
    std::fs::create_dir_all(rig.home().join("hang").join("inner")).unwrap();
    std::fs::create_dir(rig.home().join("quick")).unwrap();
    let gate = Arc::new(Gate::default());
    let _open = OpenOnDrop(Arc::clone(&gate));
    let limit = Duration::from_millis(300);
    let browser = hanging_browser(limit, &gate);
    let hang = rig.home().join("hang");

    // Three tries of the folder: each one ends at its own limit.
    for _ in 0..3 {
        let started = tokio::time::Instant::now();
        let error = list_in(&rig, &browser, &hang).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Unavailable);
        assert_eq!(error.message, READ_TIMED_OUT);
        assert!(started.elapsed() >= limit, "{:?}", started.elapsed());
    }
    // One read runs, in one place.
    assert_eq!(gate.waiting(), 1);
    assert_eq!(browser.free_places(), MAX_READS - 1);
    // The same folder by another text (`.` and `..`) is the same read.
    let again = rig.home().join("x").join("..").join(".").join("hang");
    let error = list_in(&rig, &browser, &again).await.unwrap_err();
    assert_eq!(error.message, READ_TIMED_OUT);
    assert_eq!(gate.waiting(), 1);
    // Another folder opens.
    let page = list_in(&rig, &browser, &rig.home().join("quick"))
        .await
        .unwrap();
    assert!(page.folders.is_empty());
    // A try that waits when the read ends gets its page, and the place comes
    // free.
    let (answer, ()) = tokio::join!(list_in(&rig, &browser, &hang), async {
        tokio::time::sleep(limit / 3).await;
        gate.open();
    });
    let page = answer.unwrap();
    assert_eq!(names(&page), ["inner"]);
    assert_eq!(gate.waiting(), 1);
    for _ in 0..200 {
        if browser.free_places() == MAX_READS {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(browser.free_places(), MAX_READS);
    // A later call starts a new read.
    let page = list_in(&rig, &browser, &hang).await.unwrap();
    assert_eq!(names(&page), ["inner"]);
    assert_eq!(gate.waiting(), 2);
}

/// Verify round 2 of PR #608 (P3-3): through a link of the user into a
/// hidden folder, a missing name and a name that exists get the same answer.
#[tokio::test]
async fn a_link_into_a_hidden_folder_tells_no_name_in_it() {
    let rig = Rig::new().await;
    let secret = rig.home().join(".secret");
    std::fs::create_dir_all(secret.join("exists")).unwrap();
    std::fs::write(secret.join("key"), "x").unwrap();
    platform::dir_link(&secret, &rig.home().join("h")).unwrap();
    let mut paths = vec![
        rig.home().join("h"),
        rig.home().join("h").join("exists"),
        rig.home().join("h").join("key"),
        rig.home().join("h").join("missing"),
        rig.home().join("h").join("missing").join("deeper"),
    ];
    // The same through a link into a folder that the system hides.
    let flagged = rig.home().join("flagged");
    std::fs::create_dir_all(flagged.join("exists")).unwrap();
    if hide(&flagged) {
        platform::dir_link(&flagged, &rig.home().join("f")).unwrap();
        paths.push(rig.home().join("f").join("exists"));
        paths.push(rig.home().join("f").join("missing"));
    }
    for path in paths {
        let error = rig.list(Some(&path)).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{path:?}");
        assert_eq!(error.message, HIDDEN_PATH, "{path:?}");
    }
    // Inside a folder that shows, a missing name is still "does not exist".
    let error = rig
        .list(Some(&rig.home().join("missing")))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
}

/// Verify round 2 of PR #608 (P3-1): on Windows, only the attribute "hidden"
/// hides a folder, as in Explorer. The rule is a function of the attributes,
/// so this test runs on each system.
#[test]
fn only_the_hidden_attribute_hides_a_folder_on_windows() {
    // `FILE_ATTRIBUTE_HIDDEN`, `_SYSTEM`, `_DIRECTORY`, `_READONLY`, `_REPARSE_POINT`.
    let (hidden, system, directory, readonly, reparse) = (0x2, 0x4, 0x10, 0x1, 0x400);
    assert!(platform::windows_attributes_are_hidden(hidden | directory));
    assert!(platform::windows_attributes_are_hidden(
        hidden | system | directory | reparse
    ));
    assert!(!platform::windows_attributes_are_hidden(system | directory));
    assert!(!platform::windows_attributes_are_hidden(
        readonly | system | directory
    ));
    assert!(!platform::windows_attributes_are_hidden(
        directory | reparse
    ));
}

/// Verify round 2 of PR #608 (P3-5, W14): the roots wait for their own
/// limit, not for the limit of a page.
#[tokio::test]
async fn the_roots_wait_for_their_own_limit_not_for_the_limit_of_a_page() {
    let rig = Rig::new().await;
    let slow = rig.dir.path().join("slow-room");
    std::fs::create_dir(&slow).unwrap();
    rig.room("slow", &slow).await;
    let gate = Arc::new(Gate::default());
    let _open = OpenOnDrop(Arc::clone(&gate));
    let hook_gate = Arc::clone(&gate);
    let root_limit = Duration::from_millis(200);
    let browser = FolderBrowser::new(Duration::from_secs(3))
        .with_root_limit(root_limit)
        .with_root_hook(Arc::new(move |path: Option<&str>| {
            if path.is_some_and(|path| path.ends_with("slow-room")) {
                hook_gate.wait();
            }
        }));
    let started = tokio::time::Instant::now();
    let roots = roots_in(&rig, &browser).await;
    let took = started.elapsed();
    assert!(took >= root_limit, "{took:?}");
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert_eq!(names(&roots), [HOME_NAME]);
    // A folder of that room gets the sentence of the roots.
    let error = list_in(&rig, &browser, &slow).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert_eq!(error.message, ROOT_TIMED_OUT);
    // The browser of the app: the roots wait less than a page.
    assert!(ROOT_LIMIT < READ_LIMIT);
}

/// Verify round 2 of PR #608 (P3-5, W19 and W24): a room whose folder text
/// leads to the home folder is no second root, and a room folder that became
/// a file is no root.
#[tokio::test]
async fn each_real_root_shows_once_and_a_file_is_no_root() {
    let rig = Rig::new().await;
    platform::dir_link(&rig.home(), &rig.dir.path().join("home-link")).unwrap();
    rig.room("linked", &rig.dir.path().join("home-link")).await;
    let gone = rig.dir.path().join("gone-room");
    std::fs::create_dir(&gone).unwrap();
    rig.room("gone", &gone).await;
    std::fs::remove_dir(&gone).unwrap();
    std::fs::write(&gone, "x").unwrap();
    let roots = rig.list(None).await.unwrap();
    assert_eq!(names(&roots), [HOME_NAME]);
    assert_eq!(roots.folders[0].path, rig.real(&rig.home()));
}

/// Verify round 2 of PR #608 (P3-5): a device name and a name with a dot at
/// the end go through the command itself, and no read starts.
#[cfg(windows)]
#[tokio::test]
async fn a_device_name_of_windows_is_refused_by_the_command_before_any_read() {
    let rig = Rig::new().await;
    let reads = Arc::new(Mutex::new(Vec::<String>::new()));
    let (page_reads, root_reads) = (Arc::clone(&reads), Arc::clone(&reads));
    let browser = FolderBrowser::new(READ_LIMIT)
        .with_hook(Arc::new(move |path: Option<&str>| {
            page_reads
                .lock()
                .unwrap()
                .push(path.unwrap_or("").to_owned());
        }))
        .with_root_hook(Arc::new(move |path: Option<&str>| {
            root_reads
                .lock()
                .unwrap()
                .push(path.unwrap_or("").to_owned());
        }));
    for path in [
        rig.home().join("CON"),
        rig.home().join("nul.txt"),
        rig.home().join("x."),
        rig.home().join("x ").join("y"),
        rig.home().join("COM1").join("inner"),
    ] {
        let error = list_in(&rig, &browser, &path).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{path:?}");
        assert_eq!(error.message, OUTSIDE_ROOTS, "{path:?}");
    }
    let seen = reads.lock().unwrap().clone();
    assert!(seen.is_empty(), "{seen:?}");
}

/// The review of PR #608 (P2-3): a room folder that does not answer (a share
/// that hangs) is left out of the answer. It does not break the list of the
/// roots or the other pages, it takes no place of a page read, and it keeps
/// one thread only.
#[tokio::test]
async fn a_root_that_does_not_answer_is_left_out_and_breaks_nothing_else() {
    let rig = Rig::new().await;
    let slow = rig.dir.path().join("slow-room");
    std::fs::create_dir_all(slow.join("inner")).unwrap();
    rig.room("slow", &slow).await;
    std::fs::create_dir(rig.home().join("projects")).unwrap();
    let gate = Arc::new(Gate::default());
    let _open = OpenOnDrop(Arc::clone(&gate));
    let limit = Duration::from_millis(400);
    let hook_gate = Arc::clone(&gate);
    let browser = FolderBrowser::new(limit).with_root_hook(Arc::new(move |path: Option<&str>| {
        if path.is_some_and(|path| path.ends_with("slow-room")) {
            hook_gate.wait();
        }
    }));

    // The first call waits for the root up to its limit, then leaves it out.
    let started = tokio::time::Instant::now();
    let roots = roots_in(&rig, &browser).await;
    assert!(started.elapsed() < limit * 3, "{:?}", started.elapsed());
    assert_eq!(names(&roots), [HOME_NAME]);
    assert_eq!(browser.roots_in_flight(), 1);
    assert_eq!(browser.free_places(), MAX_READS);
    // A later call does not wait for it again and starts no second task.
    let started = tokio::time::Instant::now();
    let roots = roots_in(&rig, &browser).await;
    assert!(started.elapsed() < limit, "{:?}", started.elapsed());
    assert_eq!(names(&roots), [HOME_NAME]);
    let page = list_in(&rig, &browser, &rig.home()).await.unwrap();
    assert_eq!(names(&page), ["projects"]);
    assert_eq!(gate.waiting(), 1);
    // A folder of the root that does not answer is not read.
    let error = list_in(&rig, &browser, &slow.join("inner"))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert_eq!(error.message, ROOT_TIMED_OUT);
    assert_eq!(browser.free_places(), MAX_READS);
    // When the root answers, it shows again.
    gate.open();
    for _ in 0..200 {
        if browser.roots_in_flight() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let roots = roots_in(&rig, &browser).await;
    assert_eq!(names(&roots), [HOME_NAME, "slow-room"]);
    let page = list_in(&rig, &browser, &slow.join("inner")).await.unwrap();
    assert!(page.folders.is_empty());
}
