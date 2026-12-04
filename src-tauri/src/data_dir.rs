//! The data directory of the core. The database lives in it.
//!
//! The core picks the directory with this rule. The first match wins:
//!
//! 1. The variable `AICHATROOMS_DATA_DIR`, when it is set and not empty. The
//!    value must be an absolute path.
//! 2. A debug build (`pnpm dev:app`, `pnpm tauri dev`, `pnpm tauri build --debug`):
//!    `.dev-data/` at the root of the source tree that the binary was built
//!    from. git ignores it. Thus each worktree has its own database, and a
//!    branch with other migrations cannot break the database of another branch.
//! 3. A release build: the app data directory of the OS. Tauri derives it from
//!    the identifier `dev.aichatrooms.app`. Only a release build opens the data
//!    of the user.
//!
//! The migrator stays strict. A database that has a migration that the binary
//! does not know is an error, also in a debug build. Delete `.dev-data/` to
//! start again.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// The variable that overrides the data directory.
pub const DATA_DIR_VAR: &str = "AICHATROOMS_DATA_DIR";

/// The name of the data directory of a debug build, at the root of the tree.
pub const DEV_DATA_DIR: &str = ".dev-data";

/// The kind of build. It selects the default data directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Build {
    /// A build with debug assertions.
    Debug,
    /// A build without debug assertions.
    Release,
}

impl Build {
    /// The kind of the running binary.
    pub const CURRENT: Self = if cfg!(debug_assertions) {
        Self::Debug
    } else {
        Self::Release
    };
}

/// Where the data directory came from. The core logs it at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The variable [`DATA_DIR_VAR`].
    Override,
    /// The `.dev-data/` directory of the source tree.
    DevTree,
    /// The app data directory of the OS.
    AppData,
}

/// Returns the `.dev-data/` directory of the source tree of this build.
pub fn dev_tree_dir() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    // The crate is in `src-tauri/`. The root of the tree is its parent.
    manifest_dir
        .parent()
        .unwrap_or(manifest_dir)
        .join(DEV_DATA_DIR)
}

/// Applies the rule in the module documentation.
///
/// `override_value` is the value of [`DATA_DIR_VAR`]. `app_data_dir` returns the
/// app data directory of the OS. It is called only for a release build.
///
/// # Errors
///
/// Returns [`Error::DataDir`] when the override is not an absolute path, and the
/// error of `app_data_dir` when it fails.
pub fn resolve(
    override_value: Option<OsString>,
    build: Build,
    app_data_dir: impl FnOnce() -> Result<PathBuf>,
) -> Result<(PathBuf, Source)> {
    if let Some(value) = override_value.filter(|value| !value.is_empty()) {
        let path = PathBuf::from(value);
        if !path.is_absolute() {
            return Err(Error::DataDir(format!(
                "{DATA_DIR_VAR} must be an absolute path, not {}",
                path.display()
            )));
        }
        return Ok((path, Source::Override));
    }
    match build {
        Build::Debug => Ok((dev_tree_dir(), Source::DevTree)),
        Build::Release => Ok((app_data_dir()?, Source::AppData)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_app_data_dir() -> Result<PathBuf> {
        panic!("a debug build or an override must not ask for the app data directory");
    }

    #[test]
    fn an_absolute_override_wins_in_each_build() {
        let dir = std::env::temp_dir().join("override");
        for build in [Build::Debug, Build::Release] {
            let resolved = resolve(Some(dir.clone().into()), build, no_app_data_dir).unwrap();
            assert_eq!(resolved, (dir.clone(), Source::Override));
        }
    }

    #[test]
    fn a_relative_override_is_an_error() {
        let error = resolve(Some("data".into()), Build::Debug, no_app_data_dir).unwrap_err();
        assert!(matches!(error, Error::DataDir(_)), "{error}");
    }

    #[test]
    fn an_empty_override_is_ignored() {
        let resolved = resolve(Some(OsString::new()), Build::Debug, no_app_data_dir).unwrap();
        assert_eq!(resolved.1, Source::DevTree);
    }

    #[test]
    fn a_debug_build_uses_the_dev_data_directory_of_its_tree() {
        let (dir, source) = resolve(None, Build::Debug, no_app_data_dir).unwrap();
        assert_eq!(source, Source::DevTree);
        assert!(dir.ends_with(DEV_DATA_DIR));
        // The tree root holds `src-tauri/`, so the directory is in this worktree.
        assert!(
            dir.parent()
                .unwrap()
                .join("src-tauri")
                .join("Cargo.toml")
                .is_file()
        );
    }

    #[test]
    fn a_release_build_uses_the_app_data_directory() {
        let app_data = std::env::temp_dir().join("app-data");
        let expected = app_data.clone();
        let resolved = resolve(None, Build::Release, move || Ok(app_data)).unwrap();
        assert_eq!(resolved, (expected, Source::AppData));
    }

    #[test]
    fn the_dev_data_directory_is_ignored_by_git() {
        let root = dev_tree_dir().parent().unwrap().to_path_buf();
        let gitignore = std::fs::read_to_string(root.join(".gitignore")).unwrap();
        assert!(
            gitignore.lines().any(|line| line.trim() == "/.dev-data/"),
            ".gitignore must hold the line /.dev-data/"
        );
    }
}
