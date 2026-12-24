//! CLI discovery (`docs/design.md`, section 6, "Discovery order"; PRD 5, (b)).
//!
//! The order: (1) the override (the variable
//! `AICHATROOMS_CLI_<EXECUTABLE NAME IN UPPER CASE>`, or a path of
//! `ProviderOptions.cli_paths`), (2) the setting `cli.path.<provider id>`,
//! (3) the `PATH` of the probe, (4) the fallback list `~/.local/bin`,
//! `/opt/homebrew/bin`, `/usr/local/bin`. A configured path that is not an
//! executable file is an error, not a fall-through: a person who gave a path
//! meant that path. The core starts each CLI by its full path.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use super::{DiscoverError, Discovered, FoundBy};
use crate::process::platform;

/// The prefix of the override variable.
const OVERRIDE_PREFIX: &str = "AICHATROOMS_CLI_";

/// The name of the override variable of a CLI: `AICHATROOMS_CLI_` and the
/// executable name in upper case. Each character that is not an ASCII letter
/// or digit becomes `_`, so that a shell can set the variable.
pub fn override_variable(executable_name: &str) -> String {
    let name: String = executable_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("{OVERRIDE_PREFIX}{name}")
}

/// Finds the CLI with the name `executable_name`.
///
/// `override_path` and `setting` are configured paths. `path_var` is the
/// `PATH` of the probe. `home` gives `~/.local/bin`, and a configured path
/// that starts with `~/`. A relative entry of `PATH` and a relative `home` are
/// skipped: the app runs in `/`.
///
/// # Errors
///
/// - [`DiscoverError::ConfiguredPathMissing`]: the override or the setting is
///   not an absolute path to an executable file. The search stops there.
/// - [`DiscoverError::NotFound`]: no step found an executable file.
pub fn discover(
    executable_name: &str,
    override_path: Option<&Path>,
    setting: Option<&Path>,
    path_var: Option<&OsStr>,
    home: &Path,
) -> Result<Discovered, DiscoverError> {
    for (configured, found_by) in [
        (override_path, FoundBy::Override),
        (setting, FoundBy::Setting),
    ] {
        if let Some(path) = configured {
            let path = expand_home(path, home);
            return if path.is_absolute() && platform::is_executable_file(&path) {
                Ok(Discovered { path, found_by })
            } else {
                Err(DiscoverError::ConfiguredPathMissing(path))
            };
        }
    }
    if executable_name.is_empty() || executable_name.contains('/') {
        return Err(DiscoverError::NotFound);
    }
    if let Some(path) = on_path(executable_name, path_var) {
        return Ok(Discovered {
            path,
            found_by: FoundBy::Path,
        });
    }
    fallback_paths(executable_name, home)
        .into_iter()
        .find(|candidate| platform::is_executable_file(candidate))
        .map(|path| Discovered {
            path,
            found_by: FoundBy::Fallback,
        })
        .ok_or(DiscoverError::NotFound)
}

/// A configured path that starts with `~/` is relative to `home`, when `home`
/// is absolute. A user can type such a path.
fn expand_home(path: &Path, home: &Path) -> PathBuf {
    match path.strip_prefix("~") {
        Ok(rest) if home.is_absolute() => home.join(rest),
        _ => path.to_path_buf(),
    }
}

/// The first executable file with this name in the absolute directories of
/// `path_var`.
fn on_path(executable_name: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    let names = platform::executable_names(executable_name);
    std::env::split_paths(path_var?)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|candidate| platform::is_executable_file(candidate))
}

/// The fallback list for a CLI, in order.
fn fallback_paths(executable_name: &str, home: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if home.is_absolute() {
        dirs.push(home.join(".local").join("bin"));
    }
    dirs.extend(platform::cli_fallback_dirs());
    let names = platform::executable_names(executable_name);
    dirs.iter()
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;

    /// A unique name, so that no real file in the system fallback
    /// directories is a hit.
    const NAME: &str = "aichatrooms-discover-test-cli";

    struct Tree {
        dir: tempfile::TempDir,
    }

    impl Tree {
        fn new() -> Self {
            Self {
                dir: tempfile::tempdir().unwrap(),
            }
        }

        fn root(&self) -> &Path {
            self.dir.path()
        }

        fn file(&self, relative: &str, mode: u32) -> PathBuf {
            let path = self.root().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "#!/bin/sh\n").unwrap();
            platform::set_mode(&path, mode).unwrap();
            path
        }

        fn exe(&self, relative: &str) -> PathBuf {
            self.file(relative, 0o755)
        }

        fn path_var(&self, dirs: &[&str]) -> OsString {
            std::env::join_paths(dirs.iter().map(|dir| self.root().join(dir))).unwrap()
        }

        /// A home with `~/.local/bin/<NAME>`.
        fn home_with_fallback(&self) -> (PathBuf, PathBuf) {
            let fallback = self.exe(&format!("home/.local/bin/{NAME}"));
            (self.root().join("home"), fallback)
        }
    }

    fn found(path: &Path, found_by: FoundBy) -> Result<Discovered, DiscoverError> {
        Ok(Discovered {
            path: path.to_path_buf(),
            found_by,
        })
    }

    #[test]
    fn the_override_wins_over_the_setting_path_and_fallback() {
        let tree = Tree::new();
        let configured = tree.exe("custom/my-cli");
        let setting = tree.exe("setting/my-cli");
        tree.exe(&format!("onpath/{NAME}"));
        let (home, _) = tree.home_with_fallback();
        assert_eq!(
            discover(
                NAME,
                Some(&configured),
                Some(&setting),
                Some(&tree.path_var(&["onpath"])),
                &home,
            ),
            found(&configured, FoundBy::Override)
        );
    }

    #[test]
    fn the_setting_wins_over_path_and_fallback() {
        let tree = Tree::new();
        let setting = tree.exe("setting/my-cli");
        tree.exe(&format!("onpath/{NAME}"));
        let (home, _) = tree.home_with_fallback();
        assert_eq!(
            discover(
                NAME,
                None,
                Some(&setting),
                Some(&tree.path_var(&["onpath"])),
                &home,
            ),
            found(&setting, FoundBy::Setting)
        );
    }

    #[test]
    fn a_hit_on_path_wins_over_the_fallback_list() {
        let tree = Tree::new();
        let on_path = tree.exe(&format!("second/{NAME}"));
        let (home, _) = tree.home_with_fallback();
        assert_eq!(
            discover(
                NAME,
                None,
                None,
                Some(&tree.path_var(&["empty", "second"])),
                &home,
            ),
            found(&on_path, FoundBy::Path)
        );
    }

    #[test]
    fn the_fallback_list_is_used_when_path_has_no_hit() {
        let tree = Tree::new();
        let (home, fallback) = tree.home_with_fallback();
        for path_var in [Some(tree.path_var(&["empty"])), None] {
            assert_eq!(
                discover(NAME, None, None, path_var.as_deref(), &home),
                found(&fallback, FoundBy::Fallback)
            );
        }
        let paths = fallback_paths(NAME, &home);
        if platform::UNIX_PATHS {
            assert_eq!(
                paths,
                [
                    home.join(".local/bin").join(NAME),
                    Path::new("/opt/homebrew/bin").join(NAME),
                    Path::new("/usr/local/bin").join(NAME),
                ]
            );
        }
        // On each system: `~/.local/bin` first, with each executable name,
        // then the directories of the system, in order.
        let names = platform::executable_names(NAME);
        let dirs = std::iter::once(home.join(".local").join("bin"))
            .chain(platform::cli_fallback_dirs())
            .collect::<Vec<_>>();
        let expected: Vec<PathBuf> = dirs
            .iter()
            .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
            .collect();
        assert_eq!(paths, expected);
    }

    #[test]
    fn a_configured_path_that_does_not_exist_is_an_error_also_with_a_hit_on_path() {
        let tree = Tree::new();
        tree.exe(&format!("onpath/{NAME}"));
        let (home, _) = tree.home_with_fallback();
        let missing = tree.root().join("nowhere/my-cli");
        let path_var = tree.path_var(&["onpath"]);
        let setting = tree.exe("setting/my-cli");
        // As the override, also when a setting exists.
        assert_eq!(
            discover(NAME, Some(&missing), Some(&setting), Some(&path_var), &home),
            Err(DiscoverError::ConfiguredPathMissing(missing.clone()))
        );
        // As the setting.
        assert_eq!(
            discover(NAME, None, Some(&missing), Some(&path_var), &home),
            Err(DiscoverError::ConfiguredPathMissing(missing))
        );
        // A relative path is not valid: the app runs in `/`.
        let relative = Path::new("bin/my-cli");
        assert_eq!(
            discover(NAME, Some(relative), None, Some(&path_var), &home),
            Err(DiscoverError::ConfiguredPathMissing(relative.to_path_buf()))
        );
    }

    #[test]
    fn a_directory_and_a_file_that_is_not_executable_are_not_hits() {
        let tree = Tree::new();
        // No `#!` line: a system with no permission bits also sees that the
        // file is not a program.
        let plain = tree.file(&format!("plain/{NAME}"), 0o644);
        std::fs::write(&plain, "plain text\n").unwrap();
        std::fs::create_dir_all(tree.root().join("dirs").join(NAME)).unwrap();
        let home = tree.root().join("home");
        std::fs::create_dir_all(home.join(".local/bin").join(NAME)).unwrap();
        assert_eq!(
            discover(
                NAME,
                None,
                None,
                Some(&tree.path_var(&["plain", "dirs"])),
                &home
            ),
            Err(DiscoverError::NotFound)
        );
        // As a configured path, each one is `ConfiguredPathMissing`.
        let plain = tree.root().join("plain").join(NAME);
        let dir = tree.root().join("dirs").join(NAME);
        for configured in [plain, dir] {
            assert_eq!(
                discover(NAME, Some(&configured), None, None, &home),
                Err(DiscoverError::ConfiguredPathMissing(configured.clone()))
            );
        }
        // A later directory of `PATH` with an executable file is a hit.
        let real = tree.exe(&format!("real/{NAME}"));
        assert_eq!(
            discover(
                NAME,
                None,
                None,
                Some(&tree.path_var(&["plain", "dirs", "real"])),
                &home
            ),
            found(&real, FoundBy::Path)
        );
    }

    #[test]
    fn a_symbolic_link_to_an_executable_file_is_a_hit() {
        let tree = Tree::new();
        let target = tree.exe("versions/1.0.0");
        std::fs::create_dir_all(tree.root().join("bin")).unwrap();
        let link = tree.root().join("bin").join(NAME);
        if !platform::symlink_if_possible(&target, &link).unwrap() {
            eprintln!("skipped: this Windows cannot make a symbolic link to a file");
            return;
        }
        assert_eq!(
            discover(
                NAME,
                None,
                None,
                Some(&tree.path_var(&["bin"])),
                Path::new("")
            ),
            found(&link, FoundBy::Path)
        );
    }

    #[test]
    fn relative_path_entries_and_a_relative_home_are_skipped() {
        assert_eq!(
            discover(
                NAME,
                None,
                None,
                Some(&std::env::join_paths([".", "bin"]).unwrap()),
                Path::new("home")
            ),
            Err(DiscoverError::NotFound)
        );
        // Only the directories of the system are left.
        let system = platform::cli_fallback_dirs().len() * platform::executable_names(NAME).len();
        if platform::UNIX_PATHS {
            assert_eq!(system, 2);
        }
        assert_eq!(fallback_paths(NAME, Path::new("")).len(), system);
    }

    #[test]
    fn a_configured_path_with_a_tilde_is_relative_to_home() {
        let tree = Tree::new();
        let (home, fallback) = tree.home_with_fallback();
        let configured = PathBuf::from(format!("~/.local/bin/{NAME}"));
        assert_eq!(
            discover(NAME, Some(&configured), None, None, &home),
            found(&fallback, FoundBy::Override)
        );
        // With no absolute home, the path stays relative and is not valid.
        assert_eq!(
            discover(NAME, None, Some(&configured), None, Path::new("")),
            Err(DiscoverError::ConfiguredPathMissing(configured))
        );
    }

    #[test]
    fn a_file_that_this_user_cannot_execute_is_not_a_hit() {
        let tree = Tree::new();
        // Mode 0o670: the group can execute the file, the owner (this user)
        // cannot. The mode has an execute bit, but `access` says no.
        let owner_only = tree.file(&format!("owner/{NAME}"), 0o700);
        assert!(platform::is_executable_file(&owner_only));
        let group_only = tree.file(&format!("group/{NAME}"), 0o670);
        if platform::mode_of(&group_only).unwrap() != 0o670 {
            eprintln!("skipped: this system has no permission bits");
            return;
        }
        assert!(!platform::is_executable_file(&group_only));
    }

    #[test]
    fn the_override_variable_is_the_executable_name_in_upper_case() {
        assert_eq!(override_variable("tool"), "AICHATROOMS_CLI_TOOL");
        assert_eq!(
            override_variable("aichatrooms-fake-cli"),
            "AICHATROOMS_CLI_AICHATROOMS_FAKE_CLI"
        );
    }
}
