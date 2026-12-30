//! The in-app updater (`docs/design-updater.md`; issue #485).
//!
//! Issue U1 gives the contract: the traits of section 4 and their types. The
//! later issues build the parts, each in its own file:
//!
//! - `mod.rs` (U5): `UpdateService`, the state machine and the schedule. No
//!   Tauri type.
//! - `place.rs` (U3): the package type, the place of the app and the action.
//! - `source.rs` (U3): [`UpdateSource`] with `tauri-plugin-updater`. The only
//!   file that names the plugin, and thus the only code that sends a request.
//! - `record.rs` (U5): `update.json`, what the last install did.
//!
//! Until then the core does not register the plugin and sends no request:
//! `source.rs` holds only the mark that the dependency is used.
//! `get_update_status` says that the build is not configured while
//! `tauri.conf.json` has no `plugins.updater` (section 3).
//!
//! The types of the UI boundary are in `model/update.rs`, because the hub
//! answers `HubCommand::SetUpdateHold` with [`WorkingMember`]. This module
//! re-exports them.

use std::fmt;

use async_trait::async_trait;

// The modules of the later issues (section 16). U1 declares them, so that
// U3 does not edit this file, which U5 owns. They are public, because the
// integration tests of U3 (`tests/update_server.rs`) see only public items.
// U5 adds `record` itself.
pub mod place;
pub mod source;

pub use crate::model::{
    ConfirmWhen, InstallResult, MAX_UPDATE_NOTES_CHARS, OpenPageReason, UpdateAction, UpdateCheck,
    UpdateOffer, UpdatePhase, UpdateStatus, WorkingMember,
};

/// The key of the updater in `plugins` of `tauri.conf.json` (section 3).
/// The build is configured when the key exists.
pub const UPDATER_CONFIG_KEY: &str = "updater";

/// The release page that `open_release_page` opens (section 4.2). A
/// constant: no URL comes from the UI or from `latest.json`.
pub const RELEASE_PAGE_URL: &str = "https://github.com/adam-hanna/ai-chatrooms/releases/latest";

/// The start of each endpoint that a release build accepts in
/// `AICHATROOMS_UPDATE_ENDPOINT` (section 3).
pub const RELEASE_ENDPOINT_PREFIX: &str = "https://github.com/adam-hanna/ai-chatrooms/releases/";

/// A newer version that [`UpdateSource::check`] found. Plain data: the
/// source keeps the object of the plugin itself, so that this module has no
/// Tauri type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    /// RFC 3339, from `latest.json`.
    pub date: Option<String>,
    /// The notes of `latest.json`, as the source got them. The service cuts
    /// them to [`MAX_UPDATE_NOTES_CHARS`].
    pub notes: Option<String>,
}

/// A downloaded package whose signature the source checked. The plugin
/// keeps the whole body in memory (section 4).
pub struct Package {
    bytes: Vec<u8>,
}

impl Package {
    /// A package with these bytes.
    pub fn new(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }

    /// The size of the package in bytes.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// `true` for a package with no byte.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// The bytes, for the install.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

impl fmt::Debug for Package {
    /// The size only: a package is large binary data.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Package")
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

/// The progress callback of a download: the bytes so far, and the total
/// when the server sends a length.
pub type ProgressFn = Box<dyn FnMut(u64, Option<u64>) + Send>;

/// A failed step of the updater. The text of each variant is for the log
/// and for `UpdateStatus.error`: it holds no key and no environment.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UpdateError {
    /// The build has no public key (section 3).
    #[error("updates are not set up in this build")]
    NotConfigured,
    /// The switch "Check for updates" is off (section 5.2).
    #[error("the check for updates is off")]
    Off,
    /// The check failed: the network, the server, or a `latest.json` that is
    /// not valid.
    #[error("the check failed: {0}")]
    Check(String),
    /// The download failed or stopped.
    #[error("the download failed: {0}")]
    Download(String),
    /// The download passed its size limit.
    #[error("the download is larger than {limit} bytes")]
    TooLarge { limit: u64 },
    /// The signature of the package is not valid for the public key.
    #[error("the signature of the update is not valid: {0}")]
    Signature(String),
    /// The install failed. The files of the old version are still there.
    #[error("the install failed: {0}")]
    Install(String),
    /// macOS: the plugin could neither install the new app nor put the old
    /// one back (section 7.2). The app does not restart.
    #[error("the update failed, and the app could not be put back; the earlier app is at {path}")]
    PreviousAppNotRestored { path: String },
}

/// A failed stop of the core before the install (section 7.2, steps 3 and
/// 4). Each case means: no install, and a restart in the old version.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StopError {
    /// `Core::shutdown` did not end in its time limit.
    #[error("the core did not stop in time")]
    ShutdownLate,
    /// The watchdog did not end in its time limit.
    #[error("the watchdog did not stop in time")]
    WatchdogLate,
    /// Recorded child processes still live after the end of the watchdog.
    #[error("{count} child processes did not stop")]
    ChildrenAlive { count: usize },
    /// Another failure, with its text.
    #[error("{0}")]
    Other(String),
}

/// The plugin behind a trait, so that the tests need no network and no
/// install (section 4).
#[async_trait]
pub trait UpdateSource: Send + Sync {
    /// `None`: no newer version. At most 30 s (the timeout of the builder).
    async fn check(&self) -> Result<Option<Release>, UpdateError>;
    /// Downloads and checks the signature. The source sets `Update::timeout`
    /// to 30 minutes (the plugin sets none after `check`), counts the bytes
    /// in the progress callback, and stops the task at 500 MB. The plugin
    /// keeps the whole body in memory.
    async fn download(
        &self,
        release: &Release,
        progress: ProgressFn,
    ) -> Result<Package, UpdateError>;
    /// Replaces the app. It blocks. On Windows it does not return after a
    /// success.
    fn install(&self, release: &Release, package: Package) -> Result<(), UpdateError>;
}

/// Stops the core and starts the app again. The app gives the real one
/// (section 4).
#[async_trait]
pub trait AppLife: Send + Sync {
    /// Section 7.2, steps 3 and 4: stops remote access, runs
    /// `Core::shutdown`, ends the watchdog and checks that no recorded child
    /// lives.
    async fn stop_core(&self) -> Result<(), StopError>;
    /// Starts the app again by the rules of section 6.4.
    fn restart(&self);
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::Value;

    use super::*;

    fn manifest_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    }

    fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files_under(&path, out);
            } else {
                out.push(path);
            }
        }
    }

    /// Issue U1, acceptance: the webview gets no permission of the updater
    /// plugin (sections 1 and 11, T8). The test reads each file of
    /// `capabilities/`, also the generated `commands.json`.
    #[test]
    fn no_capability_grants_an_updater_permission() {
        let mut files = Vec::new();
        files_under(&manifest_dir().join("capabilities"), &mut files);
        assert!(!files.is_empty());
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(
                !text.to_lowercase().contains("updater"),
                "{} names the updater; the webview must get no permission of it",
                file.display()
            );
        }
    }

    /// Section 3 and 12.1: when `plugins.updater` exists, it requires a
    /// signed version, has no `dangerous…` key and no `allowDowngrades`, and
    /// has one `https` endpoint. Issue U1 adds no `plugins.updater`, so the
    /// build is not configured.
    #[test]
    fn the_updater_configuration_keeps_the_rules_of_section_3() {
        let text = std::fs::read_to_string(manifest_dir().join("tauri.conf.json")).unwrap();
        let config: Value = serde_json::from_str(&text).unwrap();
        let Some(updater) = config
            .get("plugins")
            .and_then(|plugins| plugins.get(UPDATER_CONFIG_KEY))
        else {
            return;
        };
        let updater = updater.as_object().unwrap();
        assert_eq!(
            updater.get("requireSignedVersion"),
            Some(&Value::Bool(true))
        );
        assert!(!updater.contains_key("allowDowngrades"));
        assert!(
            updater
                .keys()
                .all(|key| !key.to_lowercase().starts_with("dangerous"))
        );
        let endpoints = updater["endpoints"].as_array().unwrap();
        assert_eq!(endpoints.len(), 1);
        assert!(
            endpoints[0]
                .as_str()
                .unwrap()
                .starts_with(RELEASE_ENDPOINT_PREFIX)
        );
        assert!(
            !updater["pubkey"].as_str().unwrap().is_empty(),
            "a configured build needs the public key of the owner"
        );
    }

    /// Issue U1, acceptance: the app sends no request. Only `update/source.rs`
    /// may name the plugin crate (section 4; `tests/architecture.rs` of U3
    /// checks the same rule). Before U3 that file calls nothing of it.
    #[test]
    fn only_the_source_names_the_updater_plugin() {
        let src = manifest_dir().join("src");
        let source = src.join("update").join("source.rs");
        let mut files = Vec::new();
        files_under(&src, &mut files);
        let crate_name = ["tauri", "plugin", "updater"].join("_");
        for file in files {
            if file == source || file.extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(
                !text.contains(&crate_name),
                "{} names the updater plugin; only update/source.rs may",
                file.display()
            );
        }
    }

    #[test]
    fn a_package_shows_its_size_and_not_its_bytes() {
        let package = Package::new(vec![7; 3]);
        assert_eq!(package.len(), 3);
        assert!(!package.is_empty());
        assert_eq!(format!("{package:?}"), "Package { bytes: 3 }");
        assert_eq!(package.into_bytes(), vec![7; 3]);
    }

    #[test]
    fn the_release_page_is_on_the_release_endpoint_prefix() {
        assert!(RELEASE_PAGE_URL.starts_with(RELEASE_ENDPOINT_PREFIX));
    }
}
