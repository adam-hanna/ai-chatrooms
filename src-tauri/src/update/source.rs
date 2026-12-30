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
//! install. The source never weakens a setting of the plugin, and it refuses
//! a configuration that does ([`check_config`]): `requireSignedVersion`
//! must be `true`, and `allowDowngrades` and each `dangerous…` key must not
//! be `true`. It sets its own version rule ("newer only"), and the public
//! key comes only from `tauri.conf.json`.
//!
//! The source reads `latest.json` itself, with at most
//! [`MAX_MANIFEST_BYTES`], and gives the parsed manifest to the plugin
//! (`Updater::restore_update`). The check of the plugin reads the body with
//! no size limit and gives the source no hook to set one (issue #571).
//! `restore_update` applies the same target and version rules as the check
//! of the plugin, and it always needs a signature that names the version.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tauri::{AppHandle, Runtime, Url};
use tauri_plugin_updater::{Error as PluginError, RemoteRelease, Update, UpdaterExt};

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

/// The largest `latest.json`, in bytes (1 MiB, issue #571). A manifest of
/// section 10.4 has about 2 KB: 3 packages and notes of at most a few
/// hundred characters. The source counts the bytes as they come, also with
/// no `Content-Length` or a false one, and never holds more than this.
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;

/// The `User-Agent` of the request of the manifest: the same text as the
/// plugin sends (section 5.3). The plugin does not give its constant; a
/// test checks this version against `Cargo.lock`.
const MANIFEST_USER_AGENT: &str = "tauri-plugin-updater/2.14.1";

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
    /// package. An address with a brace (also `%7B` or `%7D`) is refused:
    /// the plugin replaces `{{current_version}}`, `{{target}}` and `{{arch}}`
    /// in an endpoint, and a request must not hold the version of the app
    /// (section 5.3).
    pub fn allows(self, url: &Url) -> bool {
        let text = url.as_str().to_ascii_lowercase();
        if text.contains('{') || text.contains('}') || text.contains("%7b") || text.contains("%7d")
        {
            return false;
        }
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

    /// The updater of the plugin with the rules and the limits, and the
    /// endpoints of a check.
    fn updater(&self) -> Result<(tauri_plugin_updater::Updater, Vec<Url>), UpdateError> {
        // The plugin is registered only with its configuration, and
        // `updater_builder` needs the plugin.
        let Some(config) = self.updater_config() else {
            return Err(UpdateError::NotConfigured);
        };
        check_config(&config).map_err(UpdateError::Check)?;
        let endpoints = self.endpoints()?;
        let check = |error: PluginError| UpdateError::Check(error_text(&error));
        let rules = self.settings.rules;
        let mut builder = self
            .app
            .updater_builder()
            .timeout(self.settings.limits.check_timeout)
            // Only a newer version is an offer, whatever the configuration.
            .version_comparator(|current, release| release.version > current)
            .configure_client(move |client| client_rules(client, rules));
        // A system proxy must not see a request to the loopback address.
        if endpoints.iter().all(is_loopback) {
            builder = builder.no_proxy();
        }
        builder = builder.endpoints(endpoints.clone()).map_err(check)?;
        if let Some(key) = manifest_key(self.settings.package) {
            builder = builder.target(key);
        }
        if let Some(path) = &self.settings.executable_path {
            builder = builder.executable_path(path);
        }
        Ok((builder.build().map_err(check)?, endpoints))
    }

    /// Reads `latest.json` from the first endpoint that gives a release,
    /// with the rules of the check of the plugin 2.14.1 (issue #571, review
    /// P3-1): `204 No Content` is no offer; a failed request, a status that
    /// is not a success, and JSON that is not a release let the next
    /// endpoint answer; a body that fails (its read, its size, or its JSON)
    /// stops the check at once. `None`: no offer.
    async fn manifest(&self, endpoints: &[Url]) -> Result<Option<serde_json::Value>, UpdateError> {
        let mut client = reqwest::ClientBuilder::new()
            .user_agent(MANIFEST_USER_AGENT)
            .timeout(self.settings.limits.check_timeout);
        // A system proxy must not see a request to the loopback address.
        if endpoints.iter().all(is_loopback) {
            client = client.no_proxy();
        }
        // A release build panics in `build` without a provider (see
        // `install_tls_provider`).
        install_tls_provider();
        let client = client_rules(client, self.settings.rules)
            .build()
            .map_err(|error| UpdateError::Check(error_text(&error)))?;
        let mut last_error = "no endpoint".to_owned();
        for url in endpoints {
            let error = match read_manifest(&client, url, MAX_MANIFEST_BYTES).await {
                Ok(Manifest::NoContent) => return Ok(None),
                Ok(Manifest::Json(value)) => {
                    match serde_json::from_value::<RemoteRelease>(value.clone()) {
                        Ok(_) => return Ok(Some(value)),
                        Err(error) => format!("latest.json is not a release: {error}"),
                    }
                }
                Err(Failure::Request(error)) => error,
                Err(Failure::Body(error)) => return Err(UpdateError::Check(error)),
            };
            tracing::warn!(%url, %error, "the check of updates failed at this endpoint");
            last_error = error;
        }
        Err(UpdateError::Check(last_error))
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
                Some(exe) if exe.is_absolute() && mac_bundle(exe).is_some() => None,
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

/// Refuses a `plugins.updater` that weakens a check of the plugin: no
/// `requireSignedVersion: true`, or `allowDowngrades` or a `dangerous…` key
/// that is `true` (also in the other spelling of the plugin, with `-`).
pub fn check_config(config: &serde_json::Value) -> Result<(), String> {
    let Some(object) = config.as_object() else {
        return Err("the updater configuration is not an object".to_owned());
    };
    let is_true = |names: &[&str]| {
        names
            .iter()
            .any(|name| object.get(*name) == Some(&serde_json::Value::Bool(true)))
    };
    if !is_true(&["requireSignedVersion", "require-signed-version"]) {
        return Err("the updater configuration must have requireSignedVersion: true".to_owned());
    }
    if is_true(&["allowDowngrades", "allow-downgrades"]) {
        return Err("the updater configuration must not allow downgrades".to_owned());
    }
    if let Some(name) = object.iter().find_map(|(name, value)| {
        (name.starts_with("dangerous") && value != &serde_json::Value::Bool(false)).then_some(name)
    }) {
        return Err(format!("the updater configuration must not set {name}"));
    }
    Ok(())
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

/// Installs the `rustls` crypto provider `ring` when no provider is
/// installed, as the check of the plugin does; a provider that is already
/// there stays. The plugin builds `reqwest` with `rustls-no-provider`, and a
/// release build has no other provider, so `ClientBuilder::build` panics
/// when no provider is installed (review of PR #580, P2-1). The download of
/// the plugin makes its client with no such step: it relies on this call
/// (formerly on the check of the plugin). A test build also has `aws-lc-rs`
/// from the dev dependencies, so there `reqwest` has a fallback, and no
/// test runs the release case; the update smoke test (U8) is its first run
/// in a release build.
///
/// rustls 0.23.48 marks the `ring` provider as deprecated (no post-quantum
/// key exchange). It is the provider that the check of the plugin installs,
/// so the source keeps the behaviour of the plugin. A change of the
/// provider is a change of the plugin features, in its own PR.
#[allow(deprecated)]
fn install_tls_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // An error means that another thread installed a provider first.
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
}

/// Why the read of one endpoint failed, by the rule of the plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Failure {
    /// The request or its status failed: the next endpoint may answer.
    Request(String),
    /// The body failed (its read, its size or its JSON): the check stops.
    Body(String),
}

impl Failure {
    #[cfg(test)]
    fn text(&self) -> &str {
        match self {
            Self::Request(text) | Self::Body(text) => text,
        }
    }
}

/// The answer of one endpoint for the manifest.
#[derive(Debug, Clone, PartialEq)]
enum Manifest {
    /// `204 No Content`: no offer.
    NoContent,
    /// The parsed body.
    Json(serde_json::Value),
}

/// Reads the manifest at `url` with `client`, with at most `limit` bytes of
/// body (issue #571). A `Content-Length` over the limit stops the read before
/// the body. With no `Content-Length`, or a false one, the read counts each
/// part as it comes and stops before the body in memory would pass the
/// limit. A status that is not a success is an error.
///
/// # Errors
///
/// [`Failure::Request`] for the request or the status, [`Failure::Body`]
/// for the body, its size or its JSON.
async fn read_manifest(
    client: &reqwest::Client,
    url: &Url,
    limit: usize,
) -> Result<Manifest, Failure> {
    let mut response = client
        .get(url.clone())
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|error| Failure::Request(error_text(&error)))?;
    let status = response.status();
    if status == reqwest::StatusCode::NO_CONTENT {
        return Ok(Manifest::NoContent);
    }
    if !status.is_success() {
        return Err(Failure::Request(format!("the endpoint answered {status}")));
    }
    let too_large = || {
        Failure::Body(format!(
            "latest.json is larger than the limit of {limit} bytes"
        ))
    };
    let limit_u64 = u64::try_from(limit).unwrap_or(u64::MAX);
    if response
        .content_length()
        .is_some_and(|length| length > limit_u64)
    {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(part) = response
        .chunk()
        .await
        .map_err(|error| Failure::Body(error_text(&error)))?
    {
        if part.len() > limit.saturating_sub(body.len()) {
            return Err(too_large());
        }
        body.extend_from_slice(&part);
    }
    serde_json::from_slice(&body)
        .map(Manifest::Json)
        .map_err(|error| Failure::Body(format!("latest.json is not valid JSON: {error}")))
}

/// The text of `error` with the text of each cause, so that the log and the
/// UI see why a request failed (for example the redirect rule).
fn error_text(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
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
        let (updater, endpoints) = self.updater()?;
        let found = match self.manifest(&endpoints).await? {
            None => None,
            Some(manifest) => updater
                .restore_update(manifest)
                .map_err(|error| UpdateError::Check(error_text(&error)))?,
        };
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

    /// Review of PR #542, P3: a placeholder of the plugin in an address
    /// would put the version of the app into the request.
    #[test]
    fn an_address_with_a_placeholder_is_refused() {
        for rules in [UrlRules::Release, UrlRules::Debug] {
            for bad in [
                "https://github.com/adam-hanna/ai-chatrooms/releases/latest/download/{{current_version}}.json",
                "https://github.com/adam-hanna/ai-chatrooms/releases/latest/download/latest.json?v={{current_version}}",
                "https://github.com/adam-hanna/ai-chatrooms/releases/download/%7B%7Btarget%7D%7D/latest.json",
                "http://127.0.0.1:8080/{{arch}}/latest.json",
            ] {
                assert!(!rules.allows(&url(bad)), "{bad}");
            }
        }
    }

    /// Review of PR #542, P3: the source refuses a configuration that
    /// weakens a check of the plugin.
    #[test]
    fn a_configuration_that_weakens_a_check_is_refused() {
        let good = serde_json::json!({
            "pubkey": "key",
            "endpoints": [],
            "requireSignedVersion": true,
            "windows": { "installMode": "passive" },
        });
        assert_eq!(check_config(&good), Ok(()));
        let with = |name: &str, value: serde_json::Value| {
            let mut config = good.clone();
            config[name] = value;
            config
        };
        let mut without = good.clone();
        without
            .as_object_mut()
            .unwrap()
            .remove("requireSignedVersion");
        let kebab = serde_json::json!({ "pubkey": "key", "require-signed-version": true });
        assert_eq!(check_config(&kebab), Ok(()));
        for bad in [
            without,
            with("requireSignedVersion", false.into()),
            with("requireSignedVersion", "true".into()),
            with("allowDowngrades", true.into()),
            with("allow-downgrades", true.into()),
            with("dangerousInsecureTransportProtocol", true.into()),
            with("dangerousAcceptInvalidCerts", true.into()),
            with("dangerous-accept-invalid-hostnames", true.into()),
            with("dangerousSomethingNew", "yes".into()),
            serde_json::json!("not an object"),
        ] {
            assert!(check_config(&bad).is_err(), "{bad}");
        }
        assert_eq!(check_config(&with("allowDowngrades", false.into())), Ok(()));
        assert_eq!(
            check_config(&with("dangerousAcceptInvalidCerts", false.into())),
            Ok(())
        );
    }

    /// The settings of this app take the limits of sections 3 and 4.
    #[test]
    fn the_settings_of_this_app_have_the_default_limits() {
        assert_eq!(SourceSettings::for_this_app().limits, Limits::default());
    }

    /// Review of PR #542, P2-2: the client of the release rules refuses a
    /// plain `http` address before it connects; the debug client connects.
    #[tokio::test]
    async fn the_release_client_refuses_plain_http_before_a_connection() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/latest.json", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut accepted = 0;
            while let Ok(Ok((mut stream, _))) =
                tokio::time::timeout(Duration::from_millis(1500), listener.accept()).await
            {
                accepted += 1;
                // Read the whole request head first: on Windows a close with
                // unread data resets the connection, and the client can lose
                // the answer (review round 2, P1-B).
                let mut head = Vec::new();
                let mut buffer = [0_u8; 1024];
                while !head.windows(4).any(|part| part == b"\r\n\r\n") {
                    match stream.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => head.extend_from_slice(&buffer[..read]),
                    }
                }
                let _ = stream
                    .write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n")
                    .await;
                let _ = stream.shutdown().await;
            }
            accepted
        });
        let client = |rules| {
            client_rules(reqwest::ClientBuilder::new().no_proxy(), rules)
                .build()
                .unwrap()
        };
        let refused = client(UrlRules::Release).get(&address).send().await;
        assert!(refused.is_err(), "{refused:?}");
        let control = client(UrlRules::Debug).get(&address).send().await.unwrap();
        assert_eq!(control.status().as_u16(), 204);
        // Only the request of the debug client reached the server.
        assert_eq!(server.await.unwrap(), 1);
    }

    /// Section 5.3: the request of the manifest has the `User-Agent` of the
    /// plugin, with the version of the plugin in `Cargo.lock`.
    #[test]
    fn the_user_agent_of_the_manifest_is_that_of_the_plugin() {
        let lock = include_str!("../../Cargo.lock");
        let start = lock
            .find("name = \"tauri-plugin-updater\"\nversion = \"")
            .unwrap();
        let version = lock[start..].lines().nth(1).unwrap();
        let version = version
            .trim_start_matches("version = \"")
            .trim_end_matches('"');
        assert_eq!(
            MANIFEST_USER_AGENT,
            format!("tauri-plugin-updater/{version}")
        );
        assert_eq!(MAX_MANIFEST_BYTES, 1_048_576);
    }

    /// A server on 127.0.0.1 that answers each request with `head` and then
    /// `body`, and closes the connection. With no `content-length` in
    /// `head`, the end of the connection ends the body.
    async fn raw_server(head: String, body: Vec<u8>) -> Url {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/latest.json", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let head = head.clone();
                let body = body.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buffer = [0_u8; 1024];
                    while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                        match stream.read(&mut buffer).await {
                            Ok(0) | Err(_) => return,
                            Ok(read) => request.extend_from_slice(&buffer[..read]),
                        }
                    }
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        url(&address)
    }

    /// A JSON text of exactly `size` bytes.
    fn json_of(size: usize) -> Vec<u8> {
        let mut text = br#"{"version":"0.3.0","pad":""#.to_vec();
        let end = br#""}"#;
        text.resize(size - end.len(), b'x');
        text.extend_from_slice(end);
        text
    }

    /// Issue #571: the read stops at the limit, with a true, a false or no
    /// `Content-Length`. A body of exactly the limit passes.
    #[tokio::test]
    async fn the_manifest_read_stops_at_its_limit() {
        let limit = 4096;
        let client = client_rules(reqwest::ClientBuilder::new().no_proxy(), UrlRules::Debug)
            .build()
            .unwrap();
        let read = |url: Url| {
            let client = client.clone();
            async move { read_manifest(&client, &url, limit).await }
        };
        let ok = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\n";
        let cases = [
            // (the length header, the size of the body, a success)
            (Some(limit), limit, true),
            (None, limit, true),
            (Some(limit + 1), limit + 1, false),
            (None, limit + 1, false),
            (None, limit * 64, false),
            // A false length: the header states less than the limit. The
            // client then reads only the stated bytes, so the limit holds.
            (Some(10), limit * 64, false),
        ];
        for (length, size, good) in cases {
            let head = match length {
                Some(length) => format!("{ok}content-length: {length}\r\n\r\n"),
                None => format!("{ok}\r\n"),
            };
            let result = read(raw_server(head, json_of(size)).await).await;
            if good {
                let Ok(Manifest::Json(value)) = result else {
                    panic!("{length:?} {size}: {result:?}");
                };
                assert_eq!(value["version"], "0.3.0");
            } else {
                // Each failure of the body stops the check (the rule of
                // the plugin): the false length gives JSON that ends early.
                let Err(Failure::Body(error)) = result else {
                    panic!("{length:?} {size}: {result:?}");
                };
                if length != Some(10) {
                    assert!(error.contains("larger than the limit"), "{error}");
                }
            }
        }
        // `204 No Content` is no offer, and another status is an error.
        let no_content = "HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n".to_owned();
        assert_eq!(
            read(raw_server(no_content, Vec::new()).await).await,
            Ok(Manifest::NoContent)
        );
        let missing = "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n".to_owned();
        let error = read(raw_server(missing, Vec::new()).await)
            .await
            .unwrap_err();
        assert!(matches!(error, Failure::Request(_)), "{error:?}");
        assert!(error.text().contains("404"), "{error:?}");
    }

    /// Review of PR #580, P2-1: `install_tls_provider` installs `ring` when
    /// no provider is installed, and changes nothing when one is. (A release
    /// build has no other provider, so `reqwest` panics without it; a test
    /// build has `aws-lc-rs` too, so only the update smoke test runs that
    /// case.) No other test of this binary installs a provider.
    #[test]
    fn the_tls_provider_is_ring_and_a_second_call_changes_nothing() {
        use rustls::crypto::CryptoProvider;
        let names = |provider: &CryptoProvider| -> Vec<String> {
            let mut names: Vec<String> = provider
                .kx_groups
                .iter()
                .map(|group| format!("{:?}", group.name()))
                .chain(
                    provider
                        .cipher_suites
                        .iter()
                        .map(|suite| format!("{:?}", suite.suite())),
                )
                .collect();
            names.sort();
            names
        };
        let before = CryptoProvider::get_default().cloned();
        install_tls_provider();
        let first = CryptoProvider::get_default().cloned().unwrap();
        match before {
            #[allow(deprecated)]
            None => assert_eq!(
                names(&first),
                names(&rustls::crypto::ring::default_provider())
            ),
            Some(before) => assert!(std::sync::Arc::ptr_eq(&before, &first)),
        }
        install_tls_provider();
        let second = CryptoProvider::get_default().cloned().unwrap();
        assert!(std::sync::Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn only_a_debug_build_has_the_debug_rules() {
        assert_eq!(
            UrlRules::of_this_build() == UrlRules::Debug,
            cfg!(debug_assertions)
        );
    }
}
