//! The package type, the place of the app, and the action of section 6
//! (`docs/design-updater.md`, sections 4, 6 and 6.1). No request. The one
//! Tauri item is `bundle_type`, which tells the package of this build.
//!
//! [`action`] decides if the app can update itself where it runs:
//!
//! | Package | Condition | Action |
//! | --- | --- | --- |
//! | macOS app | Not translocated, the checks of section 6.1 pass, and no other account can change the program | `Install` |
//! | macOS app | A read-only or translocated place | `OpenPage(ReadOnlyPlace)` |
//! | macOS app | A check of section 6.1 fails | `OpenPage(NoWriteAccess)` |
//! | macOS app | Another account can change the program or a folder above it | `OpenPage(SharedPlace)` |
//! | Windows, NSIS | No other account can change the program or the temporary folder | `Install` |
//! | Windows, NSIS | Else | `OpenPage(SharedPlace)`, or `OpenPage(UnknownPackage)` with no program path |
//! | AppImage | `$APPIMAGE` names a regular file, the user can write its folder, and no other account can change the file | `Install` |
//! | AppImage | Else | `OpenPage(AppImageMissing)`, `OpenPage(NoWriteAccess)` or `OpenPage(SharedPlace)` |
//! | `.deb` | - | `OpenPage(DebPackage)` |
//! | Else | - | `OpenPage(UnknownPackage)` |
//!
//! "Other accounts" (`platform::others_can_change`): the update writes the
//! file and the restart starts it by name. In a folder that another account
//! can change, that account could put its own file at the name between the
//! install and the restart. A check that cannot tell gives `NoWriteAccess`.
//!
//! The checks of section 6.1 find each refusal of macOS before the download,
//! so that the administrator dialog of the plugin never shows. None of them
//! can damage the app: an `access` call, an empty folder beside the bundle
//! that the check removes at once, and an open of `Contents/Info.plist` for
//! writing that writes nothing. Owner step S1 passed (section 15, D1), so
//! the macOS rows are built as written.

use std::io;
use std::path::{Path, PathBuf};

use crate::model::{OpenPageReason, UpdateAction};
use crate::process::platform;

/// The package of a build, from the bundler of Tauri.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageType {
    /// A macOS app bundle, also from a DMG.
    MacApp,
    /// The NSIS installer of Windows.
    WindowsNsis,
    /// The AppImage of Linux.
    AppImage,
    /// The Debian package of Linux.
    Deb,
    /// Each other build: a development build, an MSI, an RPM.
    Other,
}

impl PackageType {
    /// The package of this build. The bundler writes it into the program.
    /// On macOS Tauri answers "app" for each build, also a development
    /// build: [`action`] then finds no bundle around the program.
    pub fn of_this_build() -> Self {
        Self::from_bundle(tauri::utils::platform::bundle_type())
    }

    /// The package for the bundle type of Tauri. `None` and each type that
    /// the release does not ship give [`PackageType::Other`].
    pub fn from_bundle(bundle: Option<tauri::utils::config::BundleType>) -> Self {
        use tauri::utils::config::BundleType;
        match bundle {
            Some(BundleType::App | BundleType::Dmg) => Self::MacApp,
            Some(BundleType::Nsis) => Self::WindowsNsis,
            Some(BundleType::AppImage) => Self::AppImage,
            Some(BundleType::Deb) => Self::Deb,
            _ => Self::Other,
        }
    }
}

/// Where the app runs: its package, its program, and `$APPIMAGE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub package: PackageType,
    /// The program of the app (`std::env::current_exe`). Empty when the
    /// system does not tell it.
    pub exe: PathBuf,
    /// The value of `APPIMAGE`, when it is set.
    pub app_image: Option<PathBuf>,
}

impl Place {
    /// The place of this app.
    pub fn of_this_app() -> Self {
        Self {
            package: PackageType::of_this_build(),
            exe: std::env::current_exe().unwrap_or_default(),
            app_image: std::env::var_os("APPIMAGE").map(PathBuf::from),
        }
    }
}

/// The checks of the place on the file system. [`SystemChecks`] does them;
/// a test gives answers of its own.
pub trait PlaceChecks {
    /// `platform::can_write`: `Ok(false)` when the system refuses, an error
    /// of the kind `ReadOnlyFilesystem` on a read-only volume.
    fn can_write(&self, path: &Path) -> io::Result<bool>;
    /// Makes the empty folder `path`, then removes it (section 6.1, check 2).
    fn make_and_remove_dir(&self, path: &Path) -> io::Result<()>;
    /// Opens the file `path` for writing, with no truncation and no create,
    /// writes nothing and closes it (section 6.1, check 3).
    fn open_for_write(&self, path: &Path) -> io::Result<()>;
    /// `true` when `path` names a regular file (a link to one counts).
    fn is_file(&self, path: &Path) -> bool;
    /// `platform::others_can_change`: why another account can change the
    /// entry `path`, or `None`.
    fn others_can_change(&self, path: &Path) -> io::Result<Option<String>>;
}

/// The checks on the real file system.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemChecks;

impl PlaceChecks for SystemChecks {
    fn can_write(&self, path: &Path) -> io::Result<bool> {
        platform::can_write(path)
    }

    fn make_and_remove_dir(&self, path: &Path) -> io::Result<()> {
        // `create_dir` fails when the name exists, so the check never
        // removes a folder that it did not make.
        std::fs::create_dir(path)?;
        std::fs::remove_dir(path)
    }

    fn open_for_write(&self, path: &Path) -> io::Result<()> {
        std::fs::OpenOptions::new().write(true).open(path).map(drop)
    }

    fn is_file(&self, path: &Path) -> bool {
        std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
    }

    fn others_can_change(&self, path: &Path) -> io::Result<Option<String>> {
        platform::others_can_change(path)
    }
}

/// The action for the place of this app, with the real checks.
pub fn action(place: &Place) -> UpdateAction {
    action_with(place, &SystemChecks)
}

/// The action for `place` (the table of the module documentation).
pub fn action_with(place: &Place, checks: &dyn PlaceChecks) -> UpdateAction {
    let reason = match place.package {
        PackageType::MacApp => mac_app(&place.exe, checks),
        PackageType::WindowsNsis => windows(&place.exe, &std::env::temp_dir(), checks),
        PackageType::AppImage => app_image(place.app_image.as_deref(), checks),
        PackageType::Deb => Err(OpenPageReason::DebPackage),
        PackageType::Other => Err(OpenPageReason::UnknownPackage),
    };
    match reason {
        Ok(()) => UpdateAction::Install,
        Err(reason) => UpdateAction::OpenPage { reason },
    }
}

/// The bundle of a macOS program: `<bundle>.app/Contents/MacOS/<program>`.
/// `None` for a program outside a bundle, for example a development build.
pub fn mac_bundle(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    let named = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app";
    named.then(|| bundle.to_path_buf())
}

/// `true` when macOS starts the app from a translocated place: a read-only
/// copy that macOS makes for an app with a quarantine attribute that the
/// user did not move (section 2.2).
pub fn is_translocated(path: &Path) -> bool {
    path.components()
        .any(|part| part.as_os_str() == "AppTranslocation")
}

/// The macOS rows of section 6.
fn mac_app(exe: &Path, checks: &dyn PlaceChecks) -> Result<(), OpenPageReason> {
    let Some(bundle) = mac_bundle(exe) else {
        return Err(OpenPageReason::UnknownPackage);
    };
    if is_translocated(&bundle) {
        return Err(OpenPageReason::ReadOnlyPlace);
    }
    let result = mac_checks(exe, &bundle, checks);
    if let Err((check, reason)) = &result {
        tracing::info!(check, ?reason, "the app cannot update itself in its place");
    }
    result.map_err(|(_, reason)| reason)
}

/// The three checks of section 6.1, in order. The error names the check
/// that failed, for the log.
fn mac_checks(
    exe: &Path,
    bundle: &Path,
    checks: &dyn PlaceChecks,
) -> Result<(), (&'static str, OpenPageReason)> {
    let Some(parent) = bundle.parent() else {
        return Err(("parent", OpenPageReason::NoWriteAccess));
    };
    for (check, path) in [("access bundle", bundle), ("access folder", parent)] {
        match checks.can_write(path) {
            Ok(true) => {}
            Ok(false) => return Err((check, OpenPageReason::NoWriteAccess)),
            Err(error) => return Err((check, reason_of(&error))),
        }
    }
    // The restart after a failed install starts this program, and the swap
    // replaces the bundle above it.
    shared(exe, checks).map_err(|reason| ("other accounts", reason))?;
    checks
        .make_and_remove_dir(&parent.join(probe_name(bundle)))
        .map_err(|error| ("folder beside the bundle", reason_of(&error)))?;
    checks
        .open_for_write(&bundle.join("Contents").join("Info.plist"))
        .map_err(|error| ("open Info.plist", reason_of(&error)))
}

/// The reason for a failed check: a read-only volume is a read-only place,
/// each other error a missing permission.
fn reason_of(error: &io::Error) -> OpenPageReason {
    if error.kind() == io::ErrorKind::ReadOnlyFilesystem {
        OpenPageReason::ReadOnlyPlace
    } else {
        OpenPageReason::NoWriteAccess
    }
}

/// The name of the empty folder of check 2: hidden, with the name of the
/// bundle and 16 random hexadecimal digits, so that it never meets a folder
/// of the user.
fn probe_name(bundle: &Path) -> String {
    let mut bytes = [0_u8; 8];
    // Without random bytes the time still gives a name that is new.
    if getrandom::fill(&mut bytes).is_err() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_nanos());
        bytes = (now as u64).to_le_bytes();
    }
    let random: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    let name = bundle
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    format!(".{name}.update-check-{random}")
}

/// The AppImage rows of section 6.
fn app_image(path: Option<&Path>, checks: &dyn PlaceChecks) -> Result<(), OpenPageReason> {
    let Some(path) = path.filter(|path| path.is_absolute()) else {
        return Err(OpenPageReason::AppImageMissing);
    };
    if !checks.is_file(path) {
        return Err(OpenPageReason::AppImageMissing);
    }
    let Some(folder) = path.parent() else {
        return Err(OpenPageReason::AppImageMissing);
    };
    match checks.can_write(folder) {
        Ok(true) => {}
        Ok(false) | Err(_) => return Err(OpenPageReason::NoWriteAccess),
    }
    shared(path, checks)
}

/// The Windows rows of section 6: the installer replaces the program, and
/// the plugin writes the installer into a new folder in the temporary
/// folder and starts it from there.
fn windows(exe: &Path, temp: &Path, checks: &dyn PlaceChecks) -> Result<(), OpenPageReason> {
    if !exe.is_absolute() {
        return Err(OpenPageReason::UnknownPackage);
    }
    shared(exe, checks)?;
    shared(temp, checks)
}

/// `SharedPlace` when another account can change the entry `path` or a
/// folder above it; `NoWriteAccess` when the check fails.
fn shared(path: &Path, checks: &dyn PlaceChecks) -> Result<(), OpenPageReason> {
    match checks.others_can_change(path) {
        Ok(None) => Ok(()),
        // The reason names the path and can name another account: only at
        // debug level in the log (review of PR #579).
        Ok(Some(reason)) => {
            tracing::info!("another account can change the place of the app");
            tracing::debug!(%reason, "the reason of the shared place");
            Err(OpenPageReason::SharedPlace)
        }
        Err(error) => {
            tracing::info!(kind = ?error.kind(), "the app cannot check who can change its place");
            tracing::debug!(%error, path = %path.display(), "the error of the check of the place");
            Err(OpenPageReason::NoWriteAccess)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use tauri::utils::config::BundleType;

    use super::*;

    /// Answers of the checks, and a record of each call.
    #[derive(Default)]
    struct FakeChecks {
        /// The answer of `can_write` for a path; each other path: `Ok(true)`.
        write: BTreeMap<PathBuf, io::ErrorKind>,
        refused: Vec<PathBuf>,
        dir: Option<io::ErrorKind>,
        open: Option<io::ErrorKind>,
        files: Vec<PathBuf>,
        /// The answer of `others_can_change` for a path: a reason, or an
        /// error. Each other path: `Ok(None)`.
        shared: BTreeMap<PathBuf, Result<String, io::ErrorKind>>,
        calls: RefCell<Vec<String>>,
    }

    impl PlaceChecks for FakeChecks {
        fn can_write(&self, path: &Path) -> io::Result<bool> {
            self.calls
                .borrow_mut()
                .push(format!("can_write {}", path.display()));
            if let Some(kind) = self.write.get(path) {
                return Err(io::Error::from(*kind));
            }
            Ok(!self.refused.iter().any(|refused| refused == path))
        }

        fn make_and_remove_dir(&self, path: &Path) -> io::Result<()> {
            self.calls
                .borrow_mut()
                .push(format!("dir {}", path.display()));
            self.dir.map_or(Ok(()), |kind| Err(io::Error::from(kind)))
        }

        fn open_for_write(&self, path: &Path) -> io::Result<()> {
            self.calls
                .borrow_mut()
                .push(format!("open {}", path.display()));
            self.open.map_or(Ok(()), |kind| Err(io::Error::from(kind)))
        }

        fn is_file(&self, path: &Path) -> bool {
            self.files.iter().any(|file| file == path)
        }

        fn others_can_change(&self, path: &Path) -> io::Result<Option<String>> {
            self.calls
                .borrow_mut()
                .push(format!("others {}", path.display()));
            match self.shared.get(path) {
                None => Ok(None),
                Some(Ok(reason)) => Ok(Some(reason.clone())),
                Some(Err(kind)) => Err(io::Error::from(*kind)),
            }
        }
    }

    fn shared_at(path: &Path) -> BTreeMap<PathBuf, Result<String, io::ErrorKind>> {
        BTreeMap::from([(path.to_path_buf(), Ok("each account can write".to_owned()))])
    }

    fn open_page(reason: OpenPageReason) -> UpdateAction {
        UpdateAction::OpenPage { reason }
    }

    fn mac(exe: &str) -> Place {
        Place {
            package: PackageType::MacApp,
            exe: PathBuf::from(exe),
            app_image: None,
        }
    }

    const MAC_EXE: &str = "/Applications/AI Chatrooms.app/Contents/MacOS/ai-chatrooms";
    const MAC_BUNDLE: &str = "/Applications/AI Chatrooms.app";

    #[test]
    fn the_package_comes_from_the_bundle_type() {
        let cases = [
            (Some(BundleType::App), PackageType::MacApp),
            (Some(BundleType::Dmg), PackageType::MacApp),
            (Some(BundleType::Nsis), PackageType::WindowsNsis),
            (Some(BundleType::AppImage), PackageType::AppImage),
            (Some(BundleType::Deb), PackageType::Deb),
            (Some(BundleType::Msi), PackageType::Other),
            (Some(BundleType::Rpm), PackageType::Other),
            (Some(BundleType::Pacman), PackageType::Other),
            (None, PackageType::Other),
        ];
        for (bundle, package) in cases {
            let shown = format!("{bundle:?}");
            assert_eq!(PackageType::from_bundle(bundle), package, "{shown}");
        }
    }

    #[test]
    fn a_mac_app_whose_checks_pass_installs_and_each_check_runs() {
        let checks = FakeChecks::default();
        assert_eq!(action_with(&mac(MAC_EXE), &checks), UpdateAction::Install);
        let calls = checks.calls.borrow();
        assert_eq!(calls.len(), 5, "{calls:?}");
        let bundle = Path::new(MAC_BUNDLE);
        let probe = Path::new("/Applications").join(".AI Chatrooms.app.update-check-");
        assert_eq!(calls[0], format!("can_write {MAC_BUNDLE}"));
        assert_eq!(calls[1], "can_write /Applications");
        assert_eq!(calls[2], format!("others {MAC_EXE}"));
        assert!(
            calls[3].starts_with(&format!("dir {}", probe.display())),
            "{calls:?}"
        );
        assert_eq!(
            calls[4],
            format!(
                "open {}",
                bundle.join("Contents").join("Info.plist").display()
            )
        );
    }

    #[test]
    fn a_translocated_app_opens_the_page_before_any_check() {
        let checks = FakeChecks::default();
        let place = mac(
            "/private/var/folders/x/AppTranslocation/1234/d/AI Chatrooms.app/Contents/MacOS/ai-chatrooms",
        );
        assert_eq!(
            action_with(&place, &checks),
            open_page(OpenPageReason::ReadOnlyPlace)
        );
        assert!(checks.calls.borrow().is_empty());
    }

    #[test]
    fn a_read_only_volume_is_a_read_only_place() {
        // A mounted DMG: `access` answers EROFS (section 2.2).
        let checks = FakeChecks {
            write: BTreeMap::from([(
                PathBuf::from("/Volumes/AI Chatrooms/AI Chatrooms.app"),
                io::ErrorKind::ReadOnlyFilesystem,
            )]),
            ..FakeChecks::default()
        };
        let place = mac("/Volumes/AI Chatrooms/AI Chatrooms.app/Contents/MacOS/ai-chatrooms");
        assert_eq!(
            action_with(&place, &checks),
            open_page(OpenPageReason::ReadOnlyPlace)
        );
        // The first refusal ends the checks.
        assert_eq!(checks.calls.borrow().len(), 1);
    }

    #[test]
    fn each_failed_check_of_section_6_1_gives_no_write_access() {
        let bundle_refused = FakeChecks {
            refused: vec![PathBuf::from(MAC_BUNDLE)],
            ..FakeChecks::default()
        };
        let folder_refused = FakeChecks {
            refused: vec![PathBuf::from("/Applications")],
            ..FakeChecks::default()
        };
        let other_error = FakeChecks {
            write: BTreeMap::from([(PathBuf::from(MAC_BUNDLE), io::ErrorKind::NotFound)]),
            ..FakeChecks::default()
        };
        let no_folder = FakeChecks {
            dir: Some(io::ErrorKind::PermissionDenied),
            ..FakeChecks::default()
        };
        let no_open = FakeChecks {
            open: Some(io::ErrorKind::PermissionDenied),
            ..FakeChecks::default()
        };
        for checks in [
            bundle_refused,
            folder_refused,
            other_error,
            no_folder,
            no_open,
        ] {
            assert_eq!(
                action_with(&mac(MAC_EXE), &checks),
                open_page(OpenPageReason::NoWriteAccess),
                "{:?}",
                checks.calls.borrow()
            );
        }
        // A read-only volume found by the open is a read-only place.
        let read_only_open = FakeChecks {
            open: Some(io::ErrorKind::ReadOnlyFilesystem),
            ..FakeChecks::default()
        };
        assert_eq!(
            action_with(&mac(MAC_EXE), &read_only_open),
            open_page(OpenPageReason::ReadOnlyPlace)
        );
    }

    /// Review of PR #542, P1-2: a macOS program that another account can
    /// change opens the page, before the folder of check 2 is made.
    #[test]
    fn a_mac_app_that_another_account_can_change_opens_the_page() {
        let shared = FakeChecks {
            shared: shared_at(Path::new(MAC_EXE)),
            ..FakeChecks::default()
        };
        assert_eq!(
            action_with(&mac(MAC_EXE), &shared),
            open_page(OpenPageReason::SharedPlace)
        );
        let calls = shared.calls.borrow();
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert!(!calls.iter().any(|call| call.starts_with("dir ")));
        // A check that cannot tell is a missing permission.
        let unknown = FakeChecks {
            shared: BTreeMap::from([(PathBuf::from(MAC_EXE), Err(io::ErrorKind::NotFound))]),
            ..FakeChecks::default()
        };
        assert_eq!(
            action_with(&mac(MAC_EXE), &unknown),
            open_page(OpenPageReason::NoWriteAccess)
        );
    }

    #[test]
    fn a_mac_program_outside_a_bundle_is_an_unknown_package() {
        for exe in [
            "/work/ai-chatrooms/src-tauri/target/debug/ai-chatrooms",
            "/Applications/AI Chatrooms/Contents/MacOS/ai-chatrooms",
            "/Applications/AI Chatrooms.app/Contents/Resources/ai-chatrooms",
            "ai-chatrooms",
            "",
        ] {
            let checks = FakeChecks::default();
            assert_eq!(
                action_with(&mac(exe), &checks),
                open_page(OpenPageReason::UnknownPackage),
                "{exe}"
            );
            assert!(checks.calls.borrow().is_empty());
        }
        assert_eq!(
            mac_bundle(Path::new(MAC_EXE)),
            Some(PathBuf::from(MAC_BUNDLE))
        );
    }

    #[test]
    fn the_windows_rows_and_a_deb() {
        // An absolute path on each system.
        let exe = std::env::temp_dir()
            .join("AI Chatrooms")
            .join("ai-chatrooms.exe");
        let temp = std::env::temp_dir();
        let place = |package, exe: &Path| Place {
            package,
            exe: exe.to_path_buf(),
            app_image: Some(PathBuf::from("/home/user/AI-Chatrooms.AppImage")),
        };
        let checks = FakeChecks {
            refused: vec![exe.parent().unwrap().to_path_buf()],
            ..FakeChecks::default()
        };
        // Windows does not ask `can_write`: the installer runs with its own
        // rights. It checks the program and the temporary folder.
        assert_eq!(
            action_with(&place(PackageType::WindowsNsis, &exe), &checks),
            UpdateAction::Install
        );
        assert_eq!(
            checks.calls.borrow().as_slice(),
            [
                format!("others {}", exe.display()),
                format!("others {}", temp.display())
            ]
        );
        for shared in [shared_at(&exe), shared_at(&temp)] {
            let checks = FakeChecks {
                shared,
                ..FakeChecks::default()
            };
            assert_eq!(
                action_with(&place(PackageType::WindowsNsis, &exe), &checks),
                open_page(OpenPageReason::SharedPlace)
            );
        }
        // No program path: the app cannot tell what the installer replaces.
        assert_eq!(
            action_with(
                &place(PackageType::WindowsNsis, Path::new("")),
                &FakeChecks::default()
            ),
            open_page(OpenPageReason::UnknownPackage)
        );

        let checks = FakeChecks::default();
        assert_eq!(
            action_with(&place(PackageType::Deb, &exe), &checks),
            open_page(OpenPageReason::DebPackage)
        );
        assert!(checks.calls.borrow().is_empty());
    }

    #[test]
    fn the_app_image_rows() {
        // An absolute path on each system: the rules are the same everywhere.
        let apps = std::env::temp_dir().join("Apps");
        let image = apps.join("AI-Chatrooms.AppImage");
        let place = |app_image: Option<&str>| Place {
            package: PackageType::AppImage,
            exe: PathBuf::from("/tmp/.mount_AiChat/usr/bin/ai-chatrooms"),
            app_image: app_image.map(PathBuf::from),
        };
        let image_text = image.to_str().unwrap();
        let present = FakeChecks {
            files: vec![image.clone()],
            ..FakeChecks::default()
        };
        assert_eq!(
            action_with(&place(Some(image_text)), &present),
            UpdateAction::Install
        );
        assert_eq!(
            present.calls.borrow().as_slice(),
            [
                format!("can_write {}", apps.display()),
                format!("others {}", image.display())
            ]
        );

        for missing in [None, Some(image_text), Some("AI-Chatrooms.AppImage")] {
            assert_eq!(
                action_with(&place(missing), &FakeChecks::default()),
                open_page(OpenPageReason::AppImageMissing),
                "{missing:?}"
            );
        }

        let folder_refused = FakeChecks {
            files: vec![image.clone()],
            refused: vec![apps.clone()],
            ..FakeChecks::default()
        };
        let folder_read_only = FakeChecks {
            files: vec![image.clone()],
            write: BTreeMap::from([(apps.clone(), io::ErrorKind::ReadOnlyFilesystem)]),
            ..FakeChecks::default()
        };
        let check_failed = FakeChecks {
            files: vec![image.clone()],
            shared: BTreeMap::from([(image.clone(), Err(io::ErrorKind::PermissionDenied))]),
            ..FakeChecks::default()
        };
        for checks in [folder_refused, folder_read_only, check_failed] {
            assert_eq!(
                action_with(&place(Some(image_text)), &checks),
                open_page(OpenPageReason::NoWriteAccess)
            );
        }

        // Review of PR #542, P1-2: a folder that each account can write,
        // also a sticky one such as /tmp, gives no install.
        let shared = FakeChecks {
            files: vec![image.clone()],
            shared: shared_at(&image),
            ..FakeChecks::default()
        };
        assert_eq!(
            action_with(&place(Some(image_text)), &shared),
            open_page(OpenPageReason::SharedPlace)
        );
    }

    /// Section 12.1: an unknown build never gives `Install`, whatever its
    /// place.
    #[test]
    fn an_unknown_build_never_installs() {
        let places = [
            MAC_EXE,
            "/usr/bin/ai-chatrooms",
            "C:\\AI Chatrooms\\ai-chatrooms.exe",
            "",
        ];
        for exe in places {
            let place = Place {
                package: PackageType::Other,
                exe: PathBuf::from(exe),
                app_image: Some(PathBuf::from("/home/user/AI-Chatrooms.AppImage")),
            };
            let checks = FakeChecks {
                files: vec![PathBuf::from("/home/user/AI-Chatrooms.AppImage")],
                ..FakeChecks::default()
            };
            assert_eq!(
                action_with(&place, &checks),
                open_page(OpenPageReason::UnknownPackage)
            );
        }
    }

    /// Each file and folder below `root`, with its size, its time of change
    /// and its content.
    fn snapshot(root: &Path) -> BTreeMap<PathBuf, (u64, std::time::SystemTime, Vec<u8>)> {
        let mut out = BTreeMap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                let meta = std::fs::symlink_metadata(&path).unwrap();
                let content = if meta.is_file() {
                    std::fs::read(&path).unwrap()
                } else {
                    stack.push(path.clone());
                    Vec::new()
                };
                out.insert(path, (meta.len(), meta.modified().unwrap(), content));
            }
        }
        out
    }

    /// Issue U3, acceptance: the checks of section 6.1 change no file of a
    /// bundle, and they leave no folder beside it.
    /// A new temporary folder and its path with no link (on macOS the
    /// temporary folder is below the link `/var`; a link gives
    /// `SharedPlace`).
    fn real_temp_dir() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(dir.path()).unwrap();
        (dir, real)
    }

    #[test]
    fn the_checks_of_section_6_1_change_no_file_of_a_bundle() {
        let (_dir, root) = real_temp_dir();
        let bundle = root.join("AI Chatrooms.app");
        let macos = bundle.join("Contents").join("MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        let exe = macos.join("ai-chatrooms");
        std::fs::write(&exe, b"program").unwrap();
        std::fs::write(bundle.join("Contents").join("Info.plist"), b"<plist/>").unwrap();
        // Times in the past, so that a change in this second is seen.
        let past = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        for file in [exe.clone(), bundle.join("Contents").join("Info.plist")] {
            std::fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(past)
                .unwrap();
        }
        let before = snapshot(&root);

        let place = Place {
            package: PackageType::MacApp,
            exe,
            app_image: None,
        };
        assert_eq!(action(&place), UpdateAction::Install);
        assert_eq!(snapshot(&root), before);
    }

    /// Gives a folder its write permission back at the end of a test, also
    /// when an assertion fails before.
    struct WritableAgain(PathBuf);

    impl Drop for WritableAgain {
        fn drop(&mut self) {
            if let Ok(meta) = std::fs::metadata(&self.0) {
                let mut open = meta.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                open.set_readonly(false);
                let _ = std::fs::set_permissions(&self.0, open);
            }
        }
    }

    #[test]
    fn the_real_checks_find_a_folder_that_the_user_cannot_write() {
        let (_dir, root) = real_temp_dir();
        let folder = root.join("Apps");
        let bundle = folder.join("AI Chatrooms.app");
        let macos = bundle.join("Contents").join("MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        std::fs::write(bundle.join("Contents").join("Info.plist"), b"<plist/>").unwrap();
        let exe = macos.join("ai-chatrooms");
        std::fs::write(&exe, b"program").unwrap();
        let mut closed = std::fs::metadata(&folder).unwrap().permissions();
        closed.set_readonly(true);
        std::fs::set_permissions(&folder, closed).unwrap();
        let _again = WritableAgain(folder.clone());

        // The user root and a Windows folder with the read-only mark can
        // still write the folder: then the check rightly passes.
        let writable = platform::can_write(&folder).unwrap();
        let place = Place {
            package: PackageType::MacApp,
            exe,
            app_image: None,
        };
        let expected = if writable {
            UpdateAction::Install
        } else {
            open_page(OpenPageReason::NoWriteAccess)
        };
        assert_eq!(action(&place), expected);
    }

    #[test]
    fn the_name_of_the_check_folder_is_hidden_and_new() {
        let bundle = Path::new("/Applications/AI Chatrooms.app");
        let first = probe_name(bundle);
        let second = probe_name(bundle);
        assert!(
            first.starts_with(".AI Chatrooms.app.update-check-"),
            "{first}"
        );
        assert_eq!(first.len(), ".AI Chatrooms.app.update-check-".len() + 16);
        assert_ne!(first, second);
    }
}
