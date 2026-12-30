//! [`UpdateSource`](super::UpdateSource) with `tauri-plugin-updater`
//! (`docs/design-updater.md`, sections 3, 4 and 5.3). The only file that
//! names the plugin, and thus the only code that can send a request.
//!
//! - [`plugin`] makes the plugin. `lib.rs` (U5) registers it only when
//!   `tauri.conf.json` has `plugins.updater`. It adds no header, no version
//!   rule and no installer argument: a request holds only the `User-Agent`
//!   of the plugin (section 5.3), and only a newer version is an offer.
//! - [`PluginSource`] checks, downloads and installs, with the limits of
//!   sections 3 and 4: 30 s for a check, 30 minutes for a download, and at
//!   most [`MAX_PACKAGE_BYTES`] for a package.
//! - [`UrlRules`] decides which addresses the source asks. A release build
//!   asks only the releases of this repository (the manifest, the package)
//!   and follows a redirect only to `https`. A debug build also permits
//!   `http` on a loopback address, for the fake server of the tests.
//! - [`choose_endpoint`] reads `AICHATROOMS_UPDATE_ENDPOINT` (section 3).
//!
//! The plugin checks the signature after the download and again in the
//! install. The source never weakens a setting of the plugin: no
//! `allowDowngrades`, no `dangerous…` key, and the public key comes only
//! from `tauri.conf.json`.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tauri::{AppHandle, Runtime, Url};
use tauri_plugin_updater::{Error as PluginError, Update, UpdaterExt};

use super::place::{PackageType, mac_bundle};
use super::{
    Package, ProgressFn, RELEASE_ENDPOINT_PREFIX, Release, UPDATER_CONFIG_KEY, UpdateError,
    UpdateSource,
};

/// The variable that replaces the endpoint (section 3).
pub const ENDPOINT_VARIABLE: &str = "AICHATROOMS_UPDATE_ENDPOINT";

/// The time limit of a check: the whole request with its body.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(30);

/// The time limit of a download: the whole request with its body. The
/// plugin sets none after a check, so the source sets it on the update.
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// The largest package, in bytes (500 MB). The plugin keeps the whole body
/// in memory; the source stops a larger download.
pub const MAX_PACKAGE_BYTES: u64 = 500_000_000;

/// The most redirects of one request. GitHub makes two for
/// `releases/latest/download/…`.
pub const MAX_REDIRECTS: usize = 10;

/// Makes the plugin (section 4, "Who registers the plugin"). It reads
/// `plugins.updater` of `tauri.conf.json`: register it only when that key
/// exists, else the start of the app fails.
pub fn plugin<R: Runtime>() -> impl tauri::plugin::Plugin<R> {
    tauri_plugin_updater::Builder::new().build()
}

/// The rules for the addresses of the requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlRules {
    /// Only `https://github.com/adam-hanna/ai-chatrooms/releases/…` for the
    /// manifest and the package, and only `https` for a redirect.
    Release,
    /// The rules of [`UrlRules::Release`], and also `http` or `https` on a
    /// loopback address.
    Debug,
}

impl UrlRules {
    /// The rules of this build.
    pub const fn of_this_build() -> Self {
        if cfg!(debug_assertions) {
            Self::Debug
        } else {
            Self::Release
        }
    }

    /// `true` when the source may ask `url` for the manifest or the
    /// package.
    pub fn allows(self, url: &Url) -> bool {
        let release = url.scheme() == "https"
            && no_user(url)
            && url.host_str() == Some("github.com")
            && url.port().is_none()
            && url.as_str().starts_with(RELEASE_ENDPOINT_PREFIX);
        release || (self == Self::Debug && self.allows_loopback(url))
    }

    /// `true` when a request may follow a redirect to `url`. The hosts of a
    /// download of GitHub change from time to time, so a release build
    /// permits each `https` host: the signature protects the package.
    pub fn allows_redirect(self, url: &Url) -> bool {
        (url.scheme() == "https" && no_user(url))
            || (self == Self::Debug && self.allows_loopback(url))
    }

    fn allows_loopback(self, url: &Url) -> bool {
        matches!(url.scheme(), "http" | "https") && no_user(url) && is_loopback(url)
    }
}

fn no_user(url: &Url) -> bool {
    url.username().is_empty() && url.password().is_none()
}

/// `true` for an address on a loopback IP address. A host name does not
/// count: the hosts file could give it another address.
pub fn is_loopback(url: &Url) -> bool {
    url.host_str()
        .map(|host| host.trim_start_matches('[').trim_end_matches(']'))
        .and_then(|host| host.parse::<std::net::IpAddr>().ok())
        .is_some_and(|ip| ip.is_loopback())
}

/// Where a check asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// The endpoints of `plugins.updater` in `tauri.conf.json`.
    Configured,
    /// The address of [`ENDPOINT_VARIABLE`].
    Variable(Url),
    /// No request: a debug build with no valid [`ENDPOINT_VARIABLE`].
    Off,
}

/// The endpoint for the value of [`ENDPOINT_VARIABLE`] (section 3). A value
/// that the rules do not permit is ignored, with a warning. The log names
/// the address of a valid value.
pub fn choose_endpoint(value: Option<&OsStr>, rules: UrlRules) -> Endpoint {
    let fallback = match rules {
        UrlRules::Release => Endpoint::Configured,
        UrlRules::Debug => Endpoint::Off,
    };
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return fallback;
    };
    let parsed = value
        .to_str()
        .and_then(|text| text.parse::<Url>().ok())
        .filter(|url| rules.allows(url));
    match parsed {
        Some(url) => {
            tracing::info!(%url, "the update endpoint comes from {ENDPOINT_VARIABLE}");
            Endpoint::Variable(url)
        }
        None => {
            tracing::warn!(
                value = %value.to_string_lossy(),
                "{ENDPOINT_VARIABLE} is not a permitted address; the app ignores it"
            );
            fallback
        }
    }
}

/// The time and size limits of the source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub check_timeout: Duration,
    pub download_timeout: Duration,
    pub max_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            check_timeout: CHECK_TIMEOUT,
            download_timeout: DOWNLOAD_TIMEOUT,
            max_bytes: MAX_PACKAGE_BYTES,
        }
    }
}

/// The settings of a [`PluginSource`]. No value comes from the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSettings {
    pub endpoint: Endpoint,
    pub package: PackageType,
    pub rules: UrlRules,
    pub limits: Limits,
    /// The file that the install replaces: the program in the macOS bundle,
    /// or the AppImage. `None` on Windows: the plugin uses the program.
    pub executable_path: Option<PathBuf>,
}

impl SourceSettings {
    /// The settings of this app: the rules of this build, the endpoint of
    /// [`ENDPOINT_VARIABLE`] or of `tauri.conf.json`, and the default
    /// limits.
    pub fn for_this_app() -> Self {
        let rules = UrlRules::of_this_build();
        let package = PackageType::of_this_build();
        let executable_path = match package {
            PackageType::MacApp => std::env::current_exe().ok(),
            PackageType::AppImage | PackageType::Deb => {
                std::env::var_os("APPIMAGE").map(PathBuf::from)
            }
            PackageType::WindowsNsis | PackageType::Other => None,
        };
        Self {
            endpoint: choose_endpoint(std::env::var_os(ENDPOINT_VARIABLE).as_deref(), rules),
            package,
            rules,
            limits: Limits::default(),
            executable_path,
        }
    }
}

/// The key of the package in `latest.json` (section 6): only the exact keys
/// `darwin-aarch64-app`, `windows-x86_64-nsis` and `linux-x86_64-appimage`
/// (for the architecture of this build). A `.deb` reads the key of the
/// AppImage, so that it sees the new version; it never installs.
/// `None` for another build: the plugin then looks for its own keys.
pub fn manifest_key(package: PackageType) -> Option<String> {
    let arch = match std::env::consts::ARCH {
        "x86" => "i686",
        "arm" => "armv7",
        other => other,
    };
    match package {
        PackageType::MacApp => Some(format!("darwin-{arch}-app")),
        PackageType::WindowsNsis => Some(format!("windows-{arch}-nsis")),
        PackageType::AppImage | PackageType::Deb => Some(format!("linux-{arch}-appimage")),
        PackageType::Other => None,
    }
}

/// [`UpdateSource`] with the plugin. It keeps the update object of the last
/// check, so that the types of `update/mod.rs` stay free of Tauri types.
pub struct PluginSource<R: Runtime> {
    app: AppHandle<R>,
    settings: SourceSettings,
    offer: Mutex<Option<Update>>,
}

impl<R: Runtime> PluginSource<R> {
    /// A source for `app`. The app must have the [`plugin`] when its
    /// configuration has `plugins.updater`.
    pub fn new(app: AppHandle<R>, settings: SourceSettings) -> Self {
        Self {
            app,
            settings,
            offer: Mutex::new(None),
        }
    }

    /// The settings of the source.
    pub fn settings(&self) -> &SourceSettings {
        &self.settings
    }

    /// The endpoints that a check asks, each one checked by the rules.
    fn endpoints(&self) -> Result<Vec<Url>, UpdateError> {
        let rules = self.settings.rules;
        let endpoints = match &self.settings.endpoint {
            Endpoint::Off => return Err(UpdateError::NotConfigured),
            Endpoint::Variable(url) => vec![url.clone()],
            Endpoint::Configured => self
                .updater_config()
                .and_then(|config| config.get("endpoints").cloned())
                .and_then(|endpoints| serde_json::from_value::<Vec<Url>>(endpoints).ok())
                .ok_or(UpdateError::NotConfigured)?,
        };
        if endpoints.is_empty() {
            return Err(UpdateError::NotConfigured);
        }
        if let Some(refused) = endpoints.iter().find(|url| !rules.allows(url)) {
            return Err(UpdateError::Check(format!(
                "the endpoint {refused} is not a permitted address"
            )));
        }
        Ok(endpoints)
    }

    fn updater_config(&self) -> Option<serde_json::Value> {
        self.app.config().plugins.0.get(UPDATER_CONFIG_KEY).cloned()
    }

    /// The updater of the plugin with the rules and the limits.
    fn updater(&self) -> Result<tauri_plugin_updater::Updater, UpdateError> {
        // The plugin is registered only with its configuration, and
        // `updater_builder` needs the plugin.
        if self.updater_config().is_none() {
            return Err(UpdateError::NotConfigured);
        }
        let endpoints = self.endpoints()?;
        let check = |error: PluginError| UpdateError::Check(error_text(&error));
        let rules = self.settings.rules;
        let mut builder = self
            .app
            .updater_builder()
            .timeout(self.settings.limits.check_timeout)
            .configure_client(move |client| client_rules(client, rules));
        // A system proxy must not see a request to the loopback address.
        if endpoints.iter().all(is_loopback) {
            builder = builder.no_proxy();
        }
        builder = builder.endpoints(endpoints).map_err(check)?;
        if let Some(key) = manifest_key(self.settings.package) {
            builder = builder.target(key);
        }
        if let Some(path) = &self.settings.executable_path {
            builder = builder.executable_path(path);
        }
        builder.build().map_err(check)
    }

    /// A copy of the update of the last check, for `release`.
    fn offered(&self, release: &Release) -> Result<Update, String> {
        let offer = self.offer.lock().unwrap_or_else(PoisonError::into_inner);
        offer
            .as_ref()
            .filter(|update| update.version == release.version)
            .cloned()
            .ok_or_else(|| format!("no check offered version {}", release.version))
    }

    /// Why this build does not download or install, or `None`.
    fn no_install(&self) -> Option<String> {
        match self.settings.package {
            PackageType::Deb => Some("a .deb updates by download from the release page".to_owned()),
            PackageType::Other => {
                Some("the app cannot tell how this build was installed".to_owned())
            }
            PackageType::MacApp => match &self.settings.executable_path {
                Some(exe) if mac_bundle(exe).is_some() => None,
                _ => Some("the app runs outside a macOS app bundle".to_owned()),
            },
            PackageType::AppImage => match &self.settings.executable_path {
                Some(path) if path.is_absolute() => None,
                _ => Some("the AppImage file is not known".to_owned()),
            },
            PackageType::WindowsNsis => None,
        }
    }
}

/// The rules of the client of each request: `https` only in a release
/// build, and the redirect rule of [`UrlRules::allows_redirect`].
fn client_rules(client: reqwest::ClientBuilder, rules: UrlRules) -> reqwest::ClientBuilder {
    client
        .https_only(rules == UrlRules::Release)
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else if rules.allows_redirect(attempt.url()) {
                attempt.follow()
            } else {
                let refused = format!("a redirect to {} is not permitted", attempt.url());
                attempt.error(refused)
            }
        }))
}

/// The text of `error` with the text of each cause, so that the log and the
/// UI see why a request failed (for example the redirect rule).
fn error_text(error: &PluginError) -> String {
    let mut text = error.to_string();
    let mut cause = std::error::Error::source(error);
    while let Some(next) = cause {
        let next_text = next.to_string();
        if !text.contains(&next_text) {
            text.push_str(": ");
            text.push_str(&next_text);
        }
        cause = next.source();
    }
    text
}

/// `true` for an error of the signature check.
fn is_signature_error(error: &PluginError) -> bool {
    matches!(
        error,
        PluginError::Minisign(_)
            | PluginError::SignedVersionMismatch { .. }
            | PluginError::MissingSignedVersion
            | PluginError::Base64(_)
            | PluginError::SignatureUtf8(_)
    )
}

#[async_trait]
impl<R: Runtime> UpdateSource for PluginSource<R> {
    async fn check(&self) -> Result<Option<super::Release>, UpdateError> {
        let updater = self.updater()?;
        let found = updater
            .check()
            .await
            .map_err(|error| UpdateError::Check(error_text(&error)))?;
        let mut offer = self.offer.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(update) = found else {
            *offer = None;
            return Ok(None);
        };
        if !self.settings.rules.allows(&update.download_url) {
            *offer = None;
            return Err(UpdateError::Check(format!(
                "the package address {} is not a permitted address",
                update.download_url
            )));
        }
        let release = Release {
            version: update.version.clone(),
            date: update
                .raw_json
                .get("pub_date")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            notes: update.body.clone(),
        };
        *offer = Some(update);
        Ok(Some(release))
    }

    async fn download(
        &self,
        release: &Release,
        mut progress: ProgressFn,
    ) -> Result<Package, UpdateError> {
        if let Some(reason) = self.no_install() {
            return Err(UpdateError::Download(reason));
        }
        let mut update = self.offered(release).map_err(UpdateError::Download)?;
        if !self.settings.rules.allows(&update.download_url) {
            return Err(UpdateError::Download(format!(
                "the package address {} is not a permitted address",
                update.download_url
            )));
        }
        update.timeout = Some(self.settings.limits.download_timeout);
        let max = self.settings.limits.max_bytes;
        let too_large = UpdateError::TooLarge { limit: max };
        let over = Arc::new(tokio::sync::Notify::new());
        let counted = Arc::new(AtomicU64::new(0));
        let on_chunk = {
            let over = Arc::clone(&over);
            let counted = Arc::clone(&counted);
            move |len: usize, total: Option<u64>| {
                let len = u64::try_from(len).unwrap_or(u64::MAX);
                let done = counted.fetch_add(len, Ordering::SeqCst).saturating_add(len);
                if done > max || total.is_some_and(|total| total > max) {
                    over.notify_one();
                } else {
                    progress(done, total);
                }
            }
        };
        // The plugin cannot stop from its callback, so the source drops the
        // download at the next wait when the callback sees too many bytes.
        let result = tokio::select! {
            biased;
            () = over.notified() => return Err(too_large),
            result = update.download(on_chunk, || {}) => result,
        };
        let bytes = result.map_err(|error| {
            if is_signature_error(&error) {
                UpdateError::Signature(error_text(&error))
            } else {
                UpdateError::Download(error_text(&error))
            }
        })?;
        // A body that came in one go is counted here.
        let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if size > max || counted.load(Ordering::SeqCst) > max {
            return Err(too_large);
        }
        Ok(Package::new(bytes))
    }

    fn install(&self, release: &Release, package: Package) -> Result<(), UpdateError> {
        if let Some(reason) = self.no_install() {
            return Err(UpdateError::Install(reason));
        }
        let update = self.offered(release).map_err(UpdateError::Install)?;
        // The plugin checks the signature again before it changes a file.
        update
            .install(package.into_bytes())
            .map_err(|error| match error {
                PluginError::PreviousAppNotRestored(path) => UpdateError::PreviousAppNotRestored {
                    path: path.display().to_string(),
                },
                error if is_signature_error(&error) => UpdateError::Signature(error_text(&error)),
                error => UpdateError::Install(error_text(&error)),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        text.parse().unwrap()
    }

    #[test]
    fn the_limits_are_those_of_sections_3_and_4() {
        let limits = Limits::default();
        assert_eq!(limits.check_timeout, Duration::from_secs(30));
        assert_eq!(limits.download_timeout, Duration::from_secs(1800));
        assert_eq!(limits.max_bytes, 500_000_000);
    }

    #[test]
    fn a_release_build_asks_only_the_releases_of_this_repository() {
        let rules = UrlRules::Release;
        for good in [
            "https://github.com/adam-hanna/ai-chatrooms/releases/latest/download/latest.json",
            "https://github.com/adam-hanna/ai-chatrooms/releases/download/v0.2.0-rc.2/latest.json",
            "https://github.com/adam-hanna/ai-chatrooms/releases/download/v0.3.0/AI-Chatrooms_0.3.0_aarch64.app.tar.gz",
        ] {
            assert!(rules.allows(&url(good)), "{good}");
        }
        for bad in [
            "http://github.com/adam-hanna/ai-chatrooms/releases/latest/download/latest.json",
            "https://github.com/adam-hanna/ai-chatrooms/latest.json",
            "https://github.com/adam-hanna/ai-chatrooms-fork/releases/latest.json",
            "https://github.com/other/ai-chatrooms/releases/latest.json",
            "https://github.com/adam-hanna/ai-chatrooms/releases/../../../other/x/releases/latest.json",
            "https://github.com/adam-hanna/ai-chatrooms/releases/%2e%2e/%2e%2e/%2e%2e/other/latest.json",
            "https://github.com:8443/adam-hanna/ai-chatrooms/releases/latest.json",
            "https://user@github.com/adam-hanna/ai-chatrooms/releases/latest.json",
            "https://github.com.example.com/adam-hanna/ai-chatrooms/releases/latest.json",
            "https://objects.githubusercontent.com/adam-hanna/ai-chatrooms/releases/x",
            "http://127.0.0.1:8080/latest.json",
            "https://127.0.0.1:8080/latest.json",
            "file:///etc/passwd",
        ] {
            assert!(!rules.allows(&url(bad)), "{bad}");
        }
    }

    #[test]
    fn a_debug_build_also_asks_a_loopback_address() {
        let rules = UrlRules::Debug;
        for good in [
            "http://127.0.0.1:8080/latest.json",
            "http://127.0.0.2:8080/latest.json",
            "http://[::1]:8080/latest.json",
            "https://127.0.0.1/latest.json",
            "https://github.com/adam-hanna/ai-chatrooms/releases/latest/download/latest.json",
        ] {
            assert!(rules.allows(&url(good)), "{good}");
        }
        for bad in [
            "http://localhost:8080/latest.json",
            "http://192.168.1.10/latest.json",
            "http://example.invalid/latest.json",
            "http://user:secret@127.0.0.1/latest.json",
            "ftp://127.0.0.1/latest.json",
            "https://github.com/other/repo/releases/latest.json",
        ] {
            assert!(!rules.allows(&url(bad)), "{bad}");
        }
    }

    #[test]
    fn a_redirect_goes_only_to_https_or_in_a_debug_build_to_a_loopback_address() {
        for rules in [UrlRules::Release, UrlRules::Debug] {
            assert!(rules.allows_redirect(&url(
                "https://release-assets.githubusercontent.com/github-production-release-asset/1"
            )));
            assert!(!rules.allows_redirect(&url("http://example.invalid/package")));
            assert!(
                !rules
                    .allows_redirect(&url("http://github.com/adam-hanna/ai-chatrooms/releases/x"))
            );
            assert!(!rules.allows_redirect(&url("https://user:secret@example.com/x")));
            assert!(!rules.allows_redirect(&url("file:///etc/passwd")));
        }
        assert!(!UrlRules::Release.allows_redirect(&url("http://127.0.0.1:8080/x")));
        assert!(UrlRules::Debug.allows_redirect(&url("http://127.0.0.1:8080/x")));
    }

    #[test]
    fn the_endpoint_variable_follows_the_rules_of_the_build() {
        let good =
            "https://github.com/adam-hanna/ai-chatrooms/releases/download/v0.2.0-rc.2/latest.json";
        let local = "http://127.0.0.1:48485/latest.json";
        let choose = |value: Option<&str>, rules| choose_endpoint(value.map(OsStr::new), rules);

        assert_eq!(choose(None, UrlRules::Release), Endpoint::Configured);
        assert_eq!(choose(Some(""), UrlRules::Release), Endpoint::Configured);
        assert_eq!(
            choose(Some(good), UrlRules::Release),
            Endpoint::Variable(url(good))
        );
        // A release build ignores a loopback address and other values.
        assert_eq!(choose(Some(local), UrlRules::Release), Endpoint::Configured);
        assert_eq!(
            choose(Some("not a url"), UrlRules::Release),
            Endpoint::Configured
        );
        assert_eq!(
            choose(Some("https://example.com/latest.json"), UrlRules::Release),
            Endpoint::Configured
        );

        // A debug build with no valid variable never checks.
        assert_eq!(choose(None, UrlRules::Debug), Endpoint::Off);
        assert_eq!(
            choose(Some("http://example.com/x"), UrlRules::Debug),
            Endpoint::Off
        );
        assert_eq!(
            choose(Some(local), UrlRules::Debug),
            Endpoint::Variable(url(local))
        );
        assert_eq!(
            choose(Some(good), UrlRules::Debug),
            Endpoint::Variable(url(good))
        );
    }

    #[test]
    fn the_manifest_key_is_one_of_the_exact_keys_of_section_6() {
        let arch = std::env::consts::ARCH;
        assert_eq!(
            manifest_key(PackageType::MacApp),
            Some(format!("darwin-{arch}-app"))
        );
        assert_eq!(
            manifest_key(PackageType::WindowsNsis),
            Some(format!("windows-{arch}-nsis"))
        );
        assert_eq!(
            manifest_key(PackageType::AppImage),
            Some(format!("linux-{arch}-appimage"))
        );
        // The override of section 6: a `.deb` reads the AppImage key.
        assert_eq!(
            manifest_key(PackageType::Deb),
            manifest_key(PackageType::AppImage)
        );
        assert_eq!(manifest_key(PackageType::Other), None);
    }

    #[test]
    fn only_a_debug_build_has_the_debug_rules() {
        assert_eq!(
            UrlRules::of_this_build() == UrlRules::Debug,
            cfg!(debug_assertions)
        );
    }
}
