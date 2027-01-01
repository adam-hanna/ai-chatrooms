//! The fake update server (`docs/design-updater.md`, section 12.2): the real
//! plugin, through `update::source::PluginSource`, against an `axum` server
//! on 127.0.0.1.
//!
//! - Each test makes a new **test** key pair in memory ([`TestKey`]). No key
//!   is in the repository, and no test uses the key of a release.
//! - No test contacts another host. Each server binds to 127.0.0.1 on a free
//!   port. The addresses of other hosts (`example.invalid`) occur only where
//!   the source must refuse them before a connection.
//! - A test build is a debug build, so the source has the debug rules: it
//!   also permits `http` on a loopback address.
//! - A real install runs only on macOS and Linux, into a temporary folder.
//!   Windows never installs here: the plugin ends the process after it
//!   starts the installer.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ai_chatrooms::update::place::PackageType;
use ai_chatrooms::update::source::{
    Endpoint, Limits, MAX_MANIFEST_BYTES, MAX_REDIRECTS, PluginSource, SourceSettings, UrlRules,
    manifest_key, plugin,
};
use ai_chatrooms::update::{Package, Release, UpdateError, UpdateSource};
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use tauri::test::{MockRuntime, mock_builder, mock_context, noop_assets};

/// The version of the installed app in the tests.
const INSTALLED: &str = "0.2.0";

/// The version of the offer in the tests.
const OFFERED: &str = "0.3.0";

// ---------------------------------------------------------------------------
// The test key
// ---------------------------------------------------------------------------

/// A test signing key: made in memory for one test, never written to disk.
/// The format is that of `tauri signer`: base64 of the text of a minisign
/// public key, and base64 of the text of a minisign signature with the
/// version in the trusted comment.
struct TestKey {
    pair: minisign::KeyPair,
}

impl TestKey {
    fn new() -> Self {
        let pair = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .unwrap();
        Self { pair }
    }

    /// The value of `plugins.updater.pubkey`.
    fn public_key(&self) -> String {
        base64(self.pair.pk.to_box().unwrap().to_string().as_bytes())
    }

    /// The value of `signature` in `latest.json` for `bytes`, signed for
    /// `version` (`None`: a signature with no version).
    fn sign(&self, bytes: &[u8], version: Option<&str>) -> String {
        let trusted = match version {
            Some(version) => format!("timestamp:1798561091\tfile:package\tversion:{version}"),
            None => "timestamp:1798561091\tfile:package".to_owned(),
        };
        let signature = minisign::sign(
            Some(&self.pair.pk),
            &self.pair.sk,
            Cursor::new(bytes),
            Some(&trusted),
            Some("signature from a test key of tests/update_server.rs"),
        )
        .unwrap();
        base64(signature.to_string().as_bytes())
    }
}

/// Standard base64 with padding.
fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(TABLE[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[test]
fn the_base64_of_the_test_is_standard() {
    assert_eq!(base64(b""), "");
    assert_eq!(base64(b"f"), "Zg==");
    assert_eq!(base64(b"fo"), "Zm8=");
    assert_eq!(base64(b"foo"), "Zm9v");
    assert_eq!(base64(b"foobar"), "Zm9vYmFy");
}

// ---------------------------------------------------------------------------
// The fake server
// ---------------------------------------------------------------------------

/// The length rule of a body.
#[derive(Clone)]
enum Length {
    /// `Content-Length` with the true length.
    Exact,
    /// No `Content-Length`: a chunked body.
    None,
    /// `Content-Length` larger than the body, and the connection stops after
    /// the body.
    Cut,
}

/// The answer to one path.
#[derive(Clone)]
enum Reply {
    Status(StatusCode),
    Body {
        content_type: &'static str,
        bytes: Vec<u8>,
        length: Length,
    },
    /// `302 Found` with this `Location`.
    Redirect(String),
    /// The server accepts the request and never answers.
    Never,
    /// A body with no length and no end: [`ENDLESS_CHUNK`] bytes each
    /// millisecond. The slow pace keeps the memory of a broken build small.
    Endless,
}

/// The size of each part of [`Reply::Endless`] (16 KiB, so 16 MB each
/// second at most).
const ENDLESS_CHUNK: usize = 16 * 1024;

impl Reply {
    fn json(value: &Value) -> Self {
        Self::Body {
            content_type: "application/json",
            bytes: value.to_string().into_bytes(),
            length: Length::Exact,
        }
    }

    fn bytes(bytes: &[u8]) -> Self {
        Self::Body {
            content_type: "application/octet-stream",
            bytes: bytes.to_vec(),
            length: Length::Exact,
        }
    }

    fn bytes_with(bytes: &[u8], length: Length) -> Self {
        Self::Body {
            content_type: "application/octet-stream",
            bytes: bytes.to_vec(),
            length,
        }
    }
}

/// One request that the server got.
#[derive(Clone, Debug)]
struct Seen {
    path_and_query: String,
    headers: HeaderMap,
}

/// A fake update server on 127.0.0.1.
struct Server {
    base: String,
    routes: Arc<Mutex<HashMap<String, Reply>>>,
    seen: Arc<Mutex<Vec<Seen>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Server {
    async fn start() -> Self {
        let routes: Arc<Mutex<HashMap<String, Reply>>> = Arc::default();
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().fallback({
            let routes = Arc::clone(&routes);
            let seen = Arc::clone(&seen);
            move |request: Request| {
                let routes = Arc::clone(&routes);
                let seen = Arc::clone(&seen);
                async move { answer(&routes, &seen, request).await }
            }
        });
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            base,
            routes,
            seen,
            task,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn route(&self, path: &str, reply: Reply) {
        self.routes.lock().unwrap().insert(path.to_owned(), reply);
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    /// The count of requests for `path`.
    fn count(&self, path: &str) -> usize {
        self.seen()
            .iter()
            .filter(|seen| seen.path_and_query == path)
            .count()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn answer(
    routes: &Mutex<HashMap<String, Reply>>,
    seen: &Mutex<Vec<Seen>>,
    request: Request,
) -> Response {
    let path_and_query = request
        .uri()
        .path_and_query()
        .map_or_else(String::new, |path| path.as_str().to_owned());
    seen.lock().unwrap().push(Seen {
        path_and_query: path_and_query.clone(),
        headers: request.headers().clone(),
    });
    let reply = routes.lock().unwrap().get(request.uri().path()).cloned();
    match reply {
        None => StatusCode::NOT_FOUND.into_response(),
        Some(Reply::Status(status)) => status.into_response(),
        Some(Reply::Redirect(location)) => {
            (StatusCode::FOUND, [(header::LOCATION, location)]).into_response()
        }
        Some(Reply::Never) => std::future::pending().await,
        Some(Reply::Endless) => {
            let parts = futures::stream::unfold((), |()| async {
                tokio::time::sleep(Duration::from_millis(1)).await;
                Some((Ok::<_, std::io::Error>(vec![7_u8; ENDLESS_CHUNK]), ()))
            });
            let mut response = Response::new(Body::from_stream(parts));
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
            response
        }
        Some(Reply::Body {
            content_type,
            bytes,
            length,
        }) => {
            let len = bytes.len();
            // Two chunks, so that a stream has more than one part.
            let half = bytes[len / 2..].to_vec();
            let first = bytes[..len / 2].to_vec();
            let mut response = match length {
                Length::Exact => Response::new(Body::from(bytes)),
                Length::None => {
                    let parts = vec![Ok::<_, std::io::Error>(first), Ok(half)];
                    Response::new(Body::from_stream(futures::stream::iter(parts)))
                }
                Length::Cut => {
                    let parts = vec![
                        Ok(first),
                        Ok(half),
                        Err(std::io::Error::other("the connection stops")),
                    ];
                    let mut response =
                        Response::new(Body::from_stream(futures::stream::iter(parts)));
                    response
                        .headers_mut()
                        .insert(header::CONTENT_LENGTH, HeaderValue::from(len as u64 + 1000));
                    response
                }
            };
            response
                .headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
            response
        }
    }
}

// ---------------------------------------------------------------------------
// The app, the source and the manifests
// ---------------------------------------------------------------------------

/// The package of this system, as a release build of it has it.
fn native_package() -> PackageType {
    match std::env::consts::OS {
        "macos" => PackageType::MacApp,
        "windows" => PackageType::WindowsNsis,
        _ => PackageType::AppImage,
    }
}

/// A test app with the plugin and the `plugins.updater` of section 3, with
/// the public key of `key` and the endpoints `endpoints`.
fn app_with(key: &TestKey, version: &str, endpoints: &[String]) -> tauri::App<MockRuntime> {
    let mut context = mock_context(noop_assets());
    context.config_mut().plugins.0.insert(
        "updater".to_owned(),
        json!({
            "pubkey": key.public_key(),
            "endpoints": endpoints,
            "requireSignedVersion": true,
            "windows": { "installMode": "passive" },
        }),
    );
    context.package_info_mut().version = version.parse().unwrap();
    mock_builder().plugin(plugin()).build(context).unwrap()
}

/// A test app whose configuration names only an address that no test
/// serves: each test gives its endpoint in the settings.
fn app(key: &TestKey) -> tauri::App<MockRuntime> {
    app_with(
        key,
        INSTALLED,
        &["http://127.0.0.1:9/unused.json".to_owned()],
    )
}

/// The settings of a test: the debug rules, short limits and the package of
/// this system. The file to replace does not exist, so that an install
/// could change nothing: a test that installs sets its own file in a
/// temporary folder. Never the program of the tests: the plugin would
/// replace it.
fn settings(endpoint: &str) -> SourceSettings {
    let missing = std::env::temp_dir().join("ai-chatrooms-update-test-never-made");
    let executable_path = match native_package() {
        PackageType::MacApp => Some(
            missing
                .join("AI Chatrooms.app")
                .join("Contents")
                .join("MacOS")
                .join("ai-chatrooms"),
        ),
        PackageType::AppImage => Some(missing.join("AI-Chatrooms.AppImage")),
        // Windows: no test installs, but a path in the temporary folder
        // keeps the plugin away from the program of the tests.
        _ => Some(missing.join("ai-chatrooms.exe")),
    };
    SourceSettings {
        endpoint: Endpoint::Variable(endpoint.parse().unwrap()),
        package: native_package(),
        rules: UrlRules::Debug,
        limits: Limits {
            check_timeout: Duration::from_secs(5),
            download_timeout: Duration::from_secs(5),
            max_bytes: 1 << 20,
        },
        executable_path,
    }
}

fn source(app: &tauri::App<MockRuntime>, settings: SourceSettings) -> PluginSource<MockRuntime> {
    PluginSource::new(app.handle().clone(), settings)
}

/// A `latest.json` of section 10.4 with one platform `key`.
fn manifest(version: &str, key: &str, url: &str, signature: &str) -> Value {
    json!({
        "version": version,
        "notes": "Test notes.",
        "pub_date": "2027-01-15T10:00:00Z",
        "platforms": { key: { "url": url, "signature": signature } },
    })
}

fn native_key() -> String {
    manifest_key(native_package()).unwrap()
}

/// Some bytes of a package for the tests that do not install.
fn package_bytes() -> Vec<u8> {
    (0..20_000_u32).flat_map(u32::to_le_bytes).collect()
}

/// A server with a good offer: `/latest.json` names `/package`, signed by
/// `key` for the offered version.
async fn good_offer(key: &TestKey, bytes: &[u8]) -> Server {
    let server = Server::start().await;
    let signature = key.sign(bytes, Some(OFFERED));
    server.route(
        "/latest.json",
        Reply::json(&manifest(
            OFFERED,
            &native_key(),
            &server.url("/package"),
            &signature,
        )),
    );
    server.route("/package", Reply::bytes(bytes));
    server
}

/// The calls of a progress callback: the bytes so far, and the total.
type Calls = Arc<Mutex<Vec<(u64, Option<u64>)>>>;

/// A progress callback that records each call.
fn recorder() -> (ai_chatrooms::update::ProgressFn, Calls) {
    let calls: Calls = Arc::default();
    let record = Arc::clone(&calls);
    (
        Box::new(move |done, total| record.lock().unwrap().push((done, total))),
        calls,
    )
}

fn no_progress() -> ai_chatrooms::update::ProgressFn {
    Box::new(|_, _| {})
}

async fn checked(source: &PluginSource<MockRuntime>) -> Release {
    source.check().await.unwrap().expect("an offer")
}

// ---------------------------------------------------------------------------
// The check
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_newer_version_is_an_offer_with_its_date_and_notes() {
    let key = TestKey::new();
    let server = good_offer(&key, &package_bytes()).await;
    let app = app(&key);
    let release = checked(&source(&app, settings(&server.url("/latest.json")))).await;
    assert_eq!(
        release,
        Release {
            version: OFFERED.to_owned(),
            date: Some("2027-01-15T10:00:00Z".to_owned()),
            notes: Some("Test notes.".to_owned()),
        }
    );
    // A check downloads nothing.
    assert_eq!(server.count("/package"), 0);
    // Review of PR #580, P2-1: the check installed a crypto provider for
    // `rustls`. No other code of this test binary installs one, and the
    // download of the plugin needs it in a release build.
    assert!(rustls::crypto::CryptoProvider::get_default().is_some());
}

/// Review of PR #580, P3-1: the rule of the plugin for more than one
/// endpoint. A status that is not a success and JSON that is not a release
/// let the next endpoint answer; a body that is not JSON stops the check.
#[tokio::test(flavor = "multi_thread")]
async fn the_next_endpoint_answers_by_the_rule_of_the_plugin() {
    let key = TestKey::new();
    let server = good_offer(&key, &package_bytes()).await;
    server.route(
        "/error.json",
        Reply::Status(StatusCode::INTERNAL_SERVER_ERROR),
    );
    server.route("/no-release.json", Reply::json(&json!({ "platforms": {} })));
    server.route(
        "/text.json",
        Reply::Body {
            content_type: "application/json",
            bytes: b"<html>not json</html>".to_vec(),
            length: Length::Exact,
        },
    );
    let check = |first: &str| {
        let endpoints = [server.url(first), server.url("/latest.json")];
        let app = app_with(&key, INSTALLED, &endpoints);
        let mut settings = settings(&server.url("/latest.json"));
        settings.endpoint = Endpoint::Configured;
        async move { source(&app, settings).check().await }
    };
    for first in ["/error.json", "/no-release.json", "/missing.json"] {
        let release = check(first).await.unwrap().expect("an offer");
        assert_eq!(release.version, OFFERED, "{first}");
    }
    assert_eq!(server.count("/latest.json"), 3);
    let error = check("/text.json").await.unwrap_err();
    assert!(
        matches!(&error, UpdateError::Check(text) if text.contains("not valid JSON")),
        "{error:?}"
    );
    assert_eq!(
        server.count("/latest.json"),
        3,
        "the second endpoint is not asked"
    );
}

/// Section 5.3: a request holds no identifier, no app version and no room
/// data. It has the `User-Agent` of the plugin.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_holds_only_the_user_agent_of_the_plugin() {
    let key = TestKey::new();
    let server = good_offer(&key, &package_bytes()).await;
    let app = app(&key);
    let source = source(&app, settings(&server.url("/latest.json")));
    let release = checked(&source).await;
    source.download(&release, no_progress()).await.unwrap();

    let seen = server.seen();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0].path_and_query, "/latest.json");
    assert_eq!(seen[1].path_and_query, "/package");
    for request in &seen {
        let names: Vec<&str> = request.headers.keys().map(|name| name.as_str()).collect();
        for name in &names {
            assert!(
                ["host", "user-agent", "accept", "accept-encoding"].contains(name),
                "the header {name} is in {names:?}"
            );
        }
        let agent = request.headers[header::USER_AGENT].to_str().unwrap();
        assert!(agent.starts_with("tauri-plugin-updater/"), "{agent}");
        assert!(!agent.contains(INSTALLED), "{agent}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_an_older_and_a_pre_release_version_are_no_offer() {
    let key = TestKey::new();
    let server = Server::start().await;
    let app = app(&key);
    for version in [INSTALLED, "0.1.9", "0.2.0-rc.3"] {
        let bytes = package_bytes();
        server.route(
            "/latest.json",
            Reply::json(&manifest(
                version,
                &native_key(),
                &server.url("/package"),
                &key.sign(&bytes, Some(version)),
            )),
        );
        let source = source(&app, settings(&server.url("/latest.json")));
        assert_eq!(source.check().await.unwrap(), None, "{version}");
    }
    // `0.3.0-rc.1` is older than `0.3.0` (section 5.1).
    let app = app_with(
        &key,
        "0.3.0",
        &["http://127.0.0.1:9/unused.json".to_owned()],
    );
    server.route(
        "/latest.json",
        Reply::json(&manifest(
            "0.3.0-rc.1",
            &native_key(),
            &server.url("/package"),
            "x",
        )),
    );
    let source = source(&app, settings(&server.url("/latest.json")));
    assert_eq!(source.check().await.unwrap(), None);
    assert_eq!(server.count("/package"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_answer_is_a_failed_check() {
    let key = TestKey::new();
    let server = Server::start().await;
    let app = app(&key);
    let cases = [
        ("/missing.json", None),
        (
            "/error.json",
            Some(Reply::Status(StatusCode::INTERNAL_SERVER_ERROR)),
        ),
        (
            "/text.json",
            Some(Reply::Body {
                content_type: "application/json",
                bytes: b"<html>not json</html>".to_vec(),
                length: Length::Exact,
            }),
        ),
        (
            "/no-key.json",
            Some(Reply::json(&manifest(
                OFFERED,
                "plan9-x86_64-app",
                &server.url("/package"),
                "x",
            ))),
        ),
        (
            "/no-version.json",
            Some(Reply::json(&json!({ "platforms": {} }))),
        ),
    ];
    for (path, reply) in cases {
        if let Some(reply) = reply {
            server.route(path, reply);
        }
        let source = source(&app, settings(&server.url(path)));
        let error = source.check().await.unwrap_err();
        assert!(matches!(error, UpdateError::Check(_)), "{path}: {error:?}");
    }
    assert_eq!(server.count("/package"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_never_answers_ends_the_check_at_its_time_limit() {
    let key = TestKey::new();
    let server = Server::start().await;
    server.route("/latest.json", Reply::Never);
    let app = app(&key);
    let mut settings = settings(&server.url("/latest.json"));
    settings.limits.check_timeout = Duration::from_millis(500);
    let started = Instant::now();
    // With no time limit the check would wait for ever: the outer limit
    // makes such a build fail the test.
    let error = tokio::time::timeout(Duration::from_secs(10), source(&app, settings).check())
        .await
        .expect("the check ended at its time limit")
        .unwrap_err();
    assert!(matches!(error, UpdateError::Check(_)), "{error:?}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

/// A good manifest with an extra field, of exactly `size` bytes.
fn padded_manifest(key: &TestKey, server: &Server, size: usize) -> Vec<u8> {
    let bytes = package_bytes();
    let mut value = manifest(
        OFFERED,
        &native_key(),
        &server.url("/package"),
        &key.sign(&bytes, Some(OFFERED)),
    );
    value["pad"] = json!("");
    let short = value.to_string().len();
    value["pad"] = json!("x".repeat(size - short));
    let text = value.to_string().into_bytes();
    assert_eq!(text.len(), size);
    text
}

/// Issue #571: the check reads at most `MAX_MANIFEST_BYTES` of
/// `latest.json`, with a `Content-Length`, with none, and from a body with
/// no end. A manifest of exactly the limit is an offer.
#[tokio::test(flavor = "multi_thread")]
async fn a_manifest_over_the_size_limit_is_a_failed_check() {
    let key = TestKey::new();
    let server = Server::start().await;
    let app = app(&key);
    let limit = MAX_MANIFEST_BYTES;
    for length in [Length::Exact, Length::None] {
        let name = match length {
            Length::Exact => "exact",
            _ => "none",
        };
        server.route(
            "/latest.json",
            Reply::Body {
                content_type: "application/json",
                bytes: padded_manifest(&key, &server, limit),
                length: length.clone(),
            },
        );
        let source = source(&app, settings(&server.url("/latest.json")));
        assert_eq!(checked(&source).await.version, OFFERED, "{name}");

        server.route(
            "/latest.json",
            Reply::Body {
                content_type: "application/json",
                bytes: padded_manifest(&key, &server, limit + 1),
                length,
            },
        );
        let error = source.check().await.unwrap_err();
        assert!(
            matches!(&error, UpdateError::Check(text) if text.contains("larger than the limit")),
            "{name}: {error:?}"
        );
    }
    // A body with no length and no end stops at the limit, long before the
    // time limit of the check.
    server.route("/latest.json", Reply::Endless);
    let started = Instant::now();
    let error = source(&app, settings(&server.url("/latest.json")))
        .check()
        .await
        .unwrap_err();
    assert!(
        matches!(&error, UpdateError::Check(text) if text.contains("larger than the limit")),
        "{error:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(server.count("/package"), 0);
}

/// The rule of section 5.2 and 3 for the source: a debug build with no
/// valid endpoint and a build with no `plugins.updater` send no request.
#[tokio::test(flavor = "multi_thread")]
async fn no_endpoint_and_no_configuration_send_no_request() {
    let key = TestKey::new();
    let server = good_offer(&key, &package_bytes()).await;
    let app = app(&key);
    let mut off = settings(&server.url("/latest.json"));
    off.endpoint = Endpoint::Off;
    assert_eq!(
        source(&app, off).check().await.unwrap_err(),
        UpdateError::NotConfigured
    );

    // A build with no `plugins.updater` does not register the plugin.
    let bare = mock_builder().build(mock_context(noop_assets())).unwrap();
    let bare_source =
        PluginSource::new(bare.handle().clone(), settings(&server.url("/latest.json")));
    assert_eq!(
        bare_source.check().await.unwrap_err(),
        UpdateError::NotConfigured
    );
    assert!(server.seen().is_empty());
}

/// `Endpoint::Configured` asks the endpoints of `tauri.conf.json`, each one
/// checked by the rules.
#[tokio::test(flavor = "multi_thread")]
async fn the_configured_endpoint_is_checked_by_the_rules_too() {
    let key = TestKey::new();
    let server = good_offer(&key, &package_bytes()).await;
    let app = app_with(&key, INSTALLED, &[server.url("/latest.json")]);
    let mut configured = settings(&server.url("/latest.json"));
    configured.endpoint = Endpoint::Configured;
    assert_eq!(
        checked(&source(&app, configured.clone())).await.version,
        OFFERED
    );
    assert_eq!(server.count("/latest.json"), 1);

    // The release rules refuse the loopback address of the configuration
    // before a request.
    configured.rules = UrlRules::Release;
    let error = source(&app, configured).check().await.unwrap_err();
    assert!(
        matches!(&error, UpdateError::Check(text) if text.contains("not a permitted address")),
        "{error:?}"
    );
    assert_eq!(server.count("/latest.json"), 1);
}

/// Review of PR #542, P3: a configuration that weakens a check of the
/// plugin (a `--config` at build time, a later edit) sends no request.
#[tokio::test(flavor = "multi_thread")]
async fn a_configuration_that_weakens_a_check_sends_no_request() {
    let key = TestKey::new();
    let server = good_offer(&key, &package_bytes()).await;
    for (name, value) in [
        ("requireSignedVersion", json!(false)),
        ("allowDowngrades", json!(true)),
        ("dangerousInsecureTransportProtocol", json!(true)),
    ] {
        let mut context = mock_context(noop_assets());
        let mut config = json!({
            "pubkey": key.public_key(),
            "endpoints": ["http://127.0.0.1:9/unused.json"],
            "requireSignedVersion": true,
        });
        config[name] = value;
        context
            .config_mut()
            .plugins
            .0
            .insert("updater".to_owned(), config);
        context.package_info_mut().version = INSTALLED.parse().unwrap();
        let app = mock_builder().plugin(plugin()).build(context).unwrap();
        let error = source(&app, settings(&server.url("/latest.json")))
            .check()
            .await
            .unwrap_err();
        assert!(
            matches!(&error, UpdateError::Check(text) if text.contains("updater configuration")),
            "{name}: {error:?}"
        );
    }
    assert!(server.seen().is_empty());
}

// ---------------------------------------------------------------------------
// The addresses and the redirects
// ---------------------------------------------------------------------------

/// The release rules ask only the releases of this repository. A loopback
/// `http` address is refused before a request, also when a caller puts it
/// into the settings directly.
#[tokio::test(flavor = "multi_thread")]
async fn the_release_rules_refuse_plain_http_before_a_request() {
    let key = TestKey::new();
    let server = good_offer(&key, &package_bytes()).await;
    let app = app(&key);
    let mut release = settings(&server.url("/latest.json"));
    release.rules = UrlRules::Release;
    let error = source(&app, release).check().await.unwrap_err();
    assert!(
        matches!(&error, UpdateError::Check(text) if text.contains("not a permitted address")),
        "{error:?}"
    );
    assert!(server.seen().is_empty());
}

/// A package address in `latest.json` that the rules do not permit is no
/// offer, and nothing asks it.
#[tokio::test(flavor = "multi_thread")]
async fn a_package_on_another_host_is_refused() {
    let key = TestKey::new();
    let server = Server::start().await;
    let bytes = package_bytes();
    for url in [
        "http://example.invalid/package",
        "https://github.com/other/repository/releases/download/v0.3.0/package",
    ] {
        server.route(
            "/latest.json",
            Reply::json(&manifest(
                OFFERED,
                &native_key(),
                url,
                &key.sign(&bytes, Some(OFFERED)),
            )),
        );
        let app = app(&key);
        let error = source(&app, settings(&server.url("/latest.json")))
            .check()
            .await
            .unwrap_err();
        assert!(
            matches!(&error, UpdateError::Check(text) if text.contains("not a permitted address")),
            "{url}: {error:?}"
        );
    }
}

/// GitHub answers `releases/latest/download/…` with a redirect to the tag,
/// and the tag with a redirect to its file host (section 12.2). The source
/// follows them.
#[tokio::test(flavor = "multi_thread")]
async fn the_redirects_of_github_are_followed() {
    let key = TestKey::new();
    let server = Server::start().await;
    // A second server stands for the file host of GitHub.
    let files = Server::start().await;
    let bytes = package_bytes();
    server.route(
        "/releases/latest/download/latest.json",
        Reply::Redirect("/releases/download/v0.3.0/latest.json".to_owned()),
    );
    server.route(
        "/releases/download/v0.3.0/latest.json",
        Reply::Redirect(files.url("/assets/latest.json")),
    );
    files.route(
        "/assets/latest.json",
        Reply::json(&manifest(
            OFFERED,
            &native_key(),
            &server.url("/releases/latest/download/package"),
            &key.sign(&bytes, Some(OFFERED)),
        )),
    );
    server.route(
        "/releases/latest/download/package",
        Reply::Redirect("/releases/download/v0.3.0/package".to_owned()),
    );
    server.route(
        "/releases/download/v0.3.0/package",
        Reply::Redirect(files.url("/assets/package")),
    );
    files.route("/assets/package", Reply::bytes(&bytes));

    let app = app(&key);
    let source = source(
        &app,
        settings(&server.url("/releases/latest/download/latest.json")),
    );
    let release = checked(&source).await;
    let package = source.download(&release, no_progress()).await.unwrap();
    assert_eq!(package.into_bytes(), bytes);
    assert_eq!(files.count("/assets/package"), 1);
}

/// A redirect to plain `http` on another host is refused before a
/// connection, for the manifest and for the package.
#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_to_plain_http_on_another_host_is_refused() {
    let key = TestKey::new();
    let server = Server::start().await;
    let bytes = package_bytes();
    server.route(
        "/latest.json",
        Reply::Redirect("http://example.invalid/latest.json".to_owned()),
    );
    let app = app(&key);
    let error = source(&app, settings(&server.url("/latest.json")))
        .check()
        .await
        .unwrap_err();
    assert!(
        matches!(&error, UpdateError::Check(text) if text.contains("is not permitted")),
        "{error:?}"
    );

    server.route(
        "/good.json",
        Reply::json(&manifest(
            OFFERED,
            &native_key(),
            &server.url("/package"),
            &key.sign(&bytes, Some(OFFERED)),
        )),
    );
    server.route(
        "/package",
        Reply::Redirect("http://example.invalid/package".to_owned()),
    );
    let source = source(&app, settings(&server.url("/good.json")));
    let release = checked(&source).await;
    let error = source.download(&release, no_progress()).await.unwrap_err();
    assert!(
        matches!(&error, UpdateError::Download(text) if text.contains("is not permitted")),
        "{error:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_loop_ends_at_the_limit() {
    let key = TestKey::new();
    let server = Server::start().await;
    server.route("/loop.json", Reply::Redirect("/loop.json".to_owned()));
    let app = app(&key);
    let error = source(&app, settings(&server.url("/loop.json")))
        .check()
        .await
        .unwrap_err();
    assert!(
        matches!(&error, UpdateError::Check(text) if text.contains("too many redirects")),
        "{error:?}"
    );
    assert!(server.count("/loop.json") <= MAX_REDIRECTS + 1);
}

// ---------------------------------------------------------------------------
// The download and the signature
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_good_package_downloads_with_its_progress() {
    let key = TestKey::new();
    let bytes = package_bytes();
    let server = good_offer(&key, &bytes).await;
    let app = app(&key);
    let source = source(&app, settings(&server.url("/latest.json")));
    let release = checked(&source).await;
    let (progress, calls) = recorder();
    let package = source.download(&release, progress).await.unwrap();
    assert_eq!(package.len(), bytes.len());
    assert_eq!(package.into_bytes(), bytes);
    let calls = calls.lock().unwrap().clone();
    let total = bytes.len() as u64;
    assert_eq!(calls.last(), Some(&(total, Some(total))), "{calls:?}");
    assert!(
        calls.windows(2).all(|pair| pair[0].0 < pair[1].0),
        "{calls:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_package_with_no_length_downloads() {
    let key = TestKey::new();
    let bytes = package_bytes();
    let server = good_offer(&key, &bytes).await;
    server.route("/package", Reply::bytes_with(&bytes, Length::None));
    let app = app(&key);
    let source = source(&app, settings(&server.url("/latest.json")));
    let release = checked(&source).await;
    let (progress, calls) = recorder();
    let package = source.download(&release, progress).await.unwrap();
    assert_eq!(package.into_bytes(), bytes);
    let calls = calls.lock().unwrap().clone();
    assert_eq!(calls.last(), Some(&(bytes.len() as u64, None)), "{calls:?}");
}

/// Section 11, T1 and T2: only a package with a signature of the key of the
/// build, for the announced version, downloads.
#[tokio::test(flavor = "multi_thread")]
async fn each_bad_signature_is_refused() {
    let key = TestKey::new();
    let other = TestKey::new();
    let bytes = package_bytes();
    let mut changed = bytes.clone();
    changed[1234] ^= 1;
    let cases = [
        (
            "one changed byte",
            changed.clone(),
            key.sign(&bytes, Some(OFFERED)),
        ),
        (
            "another key",
            bytes.clone(),
            other.sign(&bytes, Some(OFFERED)),
        ),
        ("no version", bytes.clone(), key.sign(&bytes, None)),
        // The true package of 0.1.0, announced as 0.3.0 (section 2.2).
        (
            "an old package as new",
            bytes.clone(),
            key.sign(&bytes, Some("0.1.0")),
        ),
        ("not base64", bytes.clone(), "not base64!".to_owned()),
    ];
    let server = Server::start().await;
    let app = app(&key);
    for (case, served, signature) in cases {
        server.route(
            "/latest.json",
            Reply::json(&manifest(
                OFFERED,
                &native_key(),
                &server.url("/package"),
                &signature,
            )),
        );
        server.route("/package", Reply::bytes(&served));
        let source = source(&app, settings(&server.url("/latest.json")));
        let release = checked(&source).await;
        let error = source.download(&release, no_progress()).await.unwrap_err();
        assert!(
            matches!(error, UpdateError::Signature(_)),
            "{case}: {error:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_connection_fails_the_download() {
    let key = TestKey::new();
    let bytes = package_bytes();
    let server = good_offer(&key, &bytes).await;
    server.route("/package", Reply::bytes_with(&bytes, Length::Cut));
    let app = app(&key);
    let source = source(&app, settings(&server.url("/latest.json")));
    let release = checked(&source).await;
    let error = source.download(&release, no_progress()).await.unwrap_err();
    assert!(matches!(error, UpdateError::Download(_)), "{error:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_package_over_the_limit_is_refused() {
    let key = TestKey::new();
    // Four times the limit of the test settings (1 MiB).
    let bytes: Vec<u8> = vec![7; 4 << 20];
    for length in [Length::Exact, Length::None] {
        let server = good_offer(&key, &bytes).await;
        server.route("/package", Reply::bytes_with(&bytes, length.clone()));
        let app = app(&key);
        let source = source(&app, settings(&server.url("/latest.json")));
        let release = checked(&source).await;
        let (progress, calls) = recorder();
        let error = source.download(&release, progress).await.unwrap_err();
        assert_eq!(error, UpdateError::TooLarge { limit: 1 << 20 });
        // The progress never shows more than the limit.
        assert!(
            calls
                .lock()
                .unwrap()
                .iter()
                .all(|(done, _)| *done <= 1 << 20)
        );
    }
}

/// Review of PR #542, P1-1: the source stops a body over the limit while it
/// comes in. The check after the download alone would wait for the end of
/// the body, and this body has no end: without the early stop the download
/// ends only at its time limit, with another error.
#[tokio::test(flavor = "multi_thread")]
async fn a_body_with_no_end_stops_at_the_size_limit() {
    let key = TestKey::new();
    let server = good_offer(&key, &package_bytes()).await;
    server.route("/package", Reply::Endless);
    let app = app(&key);
    let settings = settings(&server.url("/latest.json"));
    let limit = settings.limits.max_bytes;
    assert_eq!(settings.limits.download_timeout, Duration::from_secs(5));
    let source = source(&app, settings);
    let release = checked(&source).await;
    let (progress, calls) = recorder();
    let started = Instant::now();
    let error = tokio::time::timeout(Duration::from_secs(10), source.download(&release, progress))
        .await
        .expect("the download ended")
        .unwrap_err();
    assert_eq!(error, UpdateError::TooLarge { limit });
    // 1 MiB comes in about 64 ms; the time limit is 5 s.
    assert!(
        started.elapsed() < Duration::from_millis(2500),
        "{:?}",
        started.elapsed()
    );
    let calls = calls.lock().unwrap().clone();
    assert!(calls.iter().all(|(done, _)| *done <= limit), "{calls:?}");
    assert!(!calls.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_that_never_answers_ends_at_its_time_limit() {
    let key = TestKey::new();
    let server = good_offer(&key, &package_bytes()).await;
    server.route("/package", Reply::Never);
    let app = app(&key);
    let mut settings = settings(&server.url("/latest.json"));
    settings.limits.download_timeout = Duration::from_millis(500);
    let source = source(&app, settings);
    let release = checked(&source).await;
    let started = Instant::now();
    let error = tokio::time::timeout(
        Duration::from_secs(10),
        source.download(&release, no_progress()),
    )
    .await
    .expect("the download ended at its time limit")
    .unwrap_err();
    assert!(matches!(error, UpdateError::Download(_)), "{error:?}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

/// The source downloads only the version of its last check.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_offered_version_downloads() {
    let key = TestKey::new();
    let server = good_offer(&key, &package_bytes()).await;
    let app = app(&key);
    let source = source(&app, settings(&server.url("/latest.json")));
    let other = Release {
        version: "9.9.9".to_owned(),
        date: None,
        notes: None,
    };
    // No check yet, then a check of another version.
    assert!(matches!(
        source.download(&other, no_progress()).await,
        Err(UpdateError::Download(_))
    ));
    checked(&source).await;
    assert!(matches!(
        source.download(&other, no_progress()).await,
        Err(UpdateError::Download(_))
    ));
    assert_eq!(server.count("/package"), 0);
}

// ---------------------------------------------------------------------------
// The packages that do not install
// ---------------------------------------------------------------------------

/// Section 6: a `.deb` reads the key of the AppImage, so that it sees the new
/// version, and it never downloads or installs.
#[tokio::test(flavor = "multi_thread")]
async fn a_deb_sees_the_version_and_does_not_install() {
    let key = TestKey::new();
    let bytes = package_bytes();
    let server = Server::start().await;
    server.route(
        "/latest.json",
        Reply::json(&manifest(
            OFFERED,
            &manifest_key(PackageType::AppImage).unwrap(),
            &server.url("/package"),
            &key.sign(&bytes, Some(OFFERED)),
        )),
    );
    server.route("/package", Reply::bytes(&bytes));
    let app = app(&key);
    let mut deb = settings(&server.url("/latest.json"));
    deb.package = PackageType::Deb;
    deb.executable_path = Some(std::env::temp_dir().join("never-written.AppImage"));
    let source = source(&app, deb);
    let release = checked(&source).await;
    assert_eq!(release.version, OFFERED);
    assert!(matches!(
        source.download(&release, no_progress()).await,
        Err(UpdateError::Download(_))
    ));
    assert!(matches!(
        source.install(&release, Package::new(bytes)),
        Err(UpdateError::Install(_))
    ));
    assert_eq!(server.count("/package"), 0);
}

/// A build that cannot name the file to replace never installs: an unknown
/// build, a macOS program outside a bundle, an AppImage with no path.
#[tokio::test(flavor = "multi_thread")]
async fn a_build_with_no_known_file_never_installs() {
    let key = TestKey::new();
    let bytes = package_bytes();
    let app = app(&key);
    let dir = tempfile::tempdir().unwrap();
    let cases = [
        (PackageType::Other, Some(dir.path().join("program"))),
        (
            PackageType::MacApp,
            Some(dir.path().join("target").join("debug").join("ai-chatrooms")),
        ),
        (PackageType::MacApp, None),
        (
            PackageType::MacApp,
            Some(PathBuf::from(
                "AI Chatrooms.app/Contents/MacOS/ai-chatrooms",
            )),
        ),
        (PackageType::AppImage, None),
        (
            PackageType::AppImage,
            Some(PathBuf::from("relative.AppImage")),
        ),
    ];
    for (package, path) in cases {
        let server = Server::start().await;
        let key_name = manifest_key(package).unwrap_or_else(native_key);
        server.route(
            "/latest.json",
            Reply::json(&manifest(
                OFFERED,
                &key_name,
                &server.url("/package"),
                &key.sign(&bytes, Some(OFFERED)),
            )),
        );
        server.route("/package", Reply::bytes(&bytes));
        let mut settings = settings(&server.url("/latest.json"));
        settings.package = package;
        settings.executable_path = path.clone();
        let source = source(&app, settings);
        // The check of an unknown build has no key of its own; it can fail.
        let release = Release {
            version: OFFERED.to_owned(),
            date: None,
            notes: None,
        };
        let _ = source.check().await;
        assert!(
            matches!(
                source.download(&release, no_progress()).await,
                Err(UpdateError::Download(_))
            ),
            "{package:?} {path:?}"
        );
        assert!(
            matches!(
                source.install(&release, Package::new(bytes.clone())),
                Err(UpdateError::Install(_))
            ),
            "{package:?} {path:?}"
        );
        assert_eq!(server.count("/package"), 0);
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

// ---------------------------------------------------------------------------
// The install (macOS and Linux only)
// ---------------------------------------------------------------------------

/// Each file below `root` with its content.
fn files_below(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let content = std::fs::read(&path).unwrap();
                out.push((path, content));
            }
        }
    }
    out.sort();
    out
}

/// Review of PR #542, P2-1: `install` itself refuses a build that cannot
/// name the file to replace, also with a valid package of this system and
/// a file that exists. Without the refusal the plugin would replace the
/// folder of the program (macOS) or the file (Linux), here in a temporary
/// folder. The download of the package comes from a source of a good build,
/// because `download` refuses such a build too.
#[tokio::test(flavor = "multi_thread")]
async fn install_refuses_a_build_with_no_known_file_with_a_valid_package() {
    let Some(installed) = installed() else {
        return;
    };
    let key = TestKey::new();
    let server = Server::start().await;
    let signature = key.sign(&installed.package, Some(OFFERED));
    let url = server.url("/package");
    let platform =
        format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH).replace("macos", "darwin");
    server.route(
        "/latest.json",
        Reply::json(&json!({
            "version": OFFERED,
            "platforms": {
                native_key(): { "url": url, "signature": signature },
                platform: { "url": url, "signature": signature },
            },
        })),
    );
    server.route("/package", Reply::bytes(&installed.package));
    let app = app(&key);
    let mut good = settings(&server.url("/latest.json"));
    good.executable_path = Some(installed.executable.clone());
    let good = source(&app, good);
    let release = checked(&good).await;
    let package = good
        .download(&release, no_progress())
        .await
        .unwrap()
        .into_bytes();

    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("target").join("debug").join("ai-chatrooms");
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    std::fs::write(&program, b"a program outside a bundle").unwrap();
    let mut cases = vec![(PackageType::Other, program.clone())];
    if native_package() == PackageType::MacApp {
        cases.push((PackageType::MacApp, program.clone()));
    }
    for (package_type, path) in cases {
        let before = files_below(dir.path());
        let mut settings = settings(&server.url("/latest.json"));
        settings.package = package_type;
        settings.executable_path = Some(path.clone());
        let source = source(&app, settings);
        assert_eq!(checked(&source).await.version, OFFERED);
        let bytes = Package::new(package.clone());
        let result = tokio::task::block_in_place(|| source.install(&release, bytes));
        assert!(
            matches!(result, Err(UpdateError::Install(_))),
            "{package_type:?} {path:?}: {result:?}"
        );
        assert_eq!(files_below(dir.path()), before, "{package_type:?}");
    }
}

/// An installed app of this system in a temporary folder, and the package
/// of its next version.
struct Installed {
    _dir: tempfile::TempDir,
    /// The program in the bundle (macOS) or the AppImage (Linux).
    executable: PathBuf,
    /// The file whose content shows the version.
    marker: PathBuf,
    package: Vec<u8>,
}

/// The bytes of an AppImage: the plugin checks the ELF mark.
fn app_image_bytes(version: &str) -> Vec<u8> {
    let mut bytes = b"\x7fELF".to_vec();
    bytes.extend(format!("test AppImage {version}").bytes());
    bytes.resize(4096, 0);
    bytes
}

fn write_bundle(root: &Path, version: &str) -> PathBuf {
    let bundle = root.join("AI Chatrooms.app");
    let macos = bundle.join("Contents").join("MacOS");
    std::fs::create_dir_all(&macos).unwrap();
    std::fs::write(
        bundle.join("Contents").join("Info.plist"),
        format!("<plist>{version}</plist>"),
    )
    .unwrap();
    let program = macos.join("ai-chatrooms");
    std::fs::write(&program, format!("program {version}")).unwrap();
    program
}

/// `None` on Windows, where no test installs.
fn installed() -> Option<Installed> {
    let dir = tempfile::tempdir().unwrap();
    match native_package() {
        PackageType::MacApp => {
            let installed = dir.path().join("Applications");
            std::fs::create_dir(&installed).unwrap();
            let executable = write_bundle(&installed, INSTALLED);
            // The update file of section 10.1: a `.tar.gz` of the bundle,
            // made with the `tar` of the system.
            let staged = dir.path().join("staged");
            std::fs::create_dir(&staged).unwrap();
            write_bundle(&staged, OFFERED);
            let archive = dir.path().join("package.tar.gz");
            let status = std::process::Command::new("/usr/bin/tar")
                .env("COPYFILE_DISABLE", "1")
                .arg("-czf")
                .arg(&archive)
                .arg("-C")
                .arg(&staged)
                .arg("AI Chatrooms.app")
                .status()
                .unwrap();
            assert!(status.success());
            let package = std::fs::read(&archive).unwrap();
            Some(Installed {
                marker: executable.clone(),
                executable,
                _dir: dir,
                package,
            })
        }
        PackageType::AppImage => {
            let executable = dir.path().join("AI-Chatrooms.AppImage");
            std::fs::write(&executable, app_image_bytes(INSTALLED)).unwrap();
            ai_chatrooms::process::platform::set_mode(&executable, 0o755).unwrap();
            Some(Installed {
                marker: executable.clone(),
                executable,
                _dir: dir,
                package: app_image_bytes(OFFERED),
            })
        }
        _ => None,
    }
}

/// Section 12.2: a real install in a temporary folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_good_package_installs_in_a_temporary_folder() {
    let Some(installed) = installed() else {
        return;
    };
    let before = std::fs::read(&installed.marker).unwrap();
    let key = TestKey::new();
    let server = good_offer(&key, &installed.package).await;
    let app = app(&key);
    let mut settings = settings(&server.url("/latest.json"));
    settings.executable_path = Some(installed.executable.clone());
    let source = source(&app, settings);
    let release = checked(&source).await;
    let package = source.download(&release, no_progress()).await.unwrap();
    tokio::task::block_in_place(|| source.install(&release, package)).unwrap();

    let after = std::fs::read(&installed.marker).unwrap();
    assert_ne!(after, before);
    match native_package() {
        PackageType::MacApp => assert_eq!(after, format!("program {OFFERED}").into_bytes()),
        _ => {
            assert_eq!(after, app_image_bytes(OFFERED));
            let mode = ai_chatrooms::process::platform::mode_of(&installed.executable).unwrap();
            assert_eq!(mode & 0o777, 0o755);
        }
    }
}

/// Section 11, T1: the install checks the signature again. A package whose
/// bytes changed after the download is refused, and nothing changes.
#[tokio::test(flavor = "multi_thread")]
async fn a_changed_package_is_refused_by_the_install_and_nothing_changes() {
    let Some(installed) = installed() else {
        return;
    };
    let before = std::fs::read(&installed.marker).unwrap();
    let key = TestKey::new();
    let server = good_offer(&key, &installed.package).await;
    let app = app(&key);
    let mut settings = settings(&server.url("/latest.json"));
    settings.executable_path = Some(installed.executable.clone());
    let source = source(&app, settings);
    let release = checked(&source).await;
    let mut bytes = source
        .download(&release, no_progress())
        .await
        .unwrap()
        .into_bytes();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    let error =
        tokio::task::block_in_place(|| source.install(&release, Package::new(bytes))).unwrap_err();
    assert!(matches!(error, UpdateError::Signature(_)), "{error:?}");
    assert_eq!(std::fs::read(&installed.marker).unwrap(), before);

    // A package signed with another key is refused at the install too.
    let other = TestKey::new();
    let other_app = app_with(
        &other,
        INSTALLED,
        &["http://127.0.0.1:9/unused.json".to_owned()],
    );
    let mut settings = self::settings(&server.url("/latest.json"));
    settings.executable_path = Some(installed.executable.clone());
    let other_source = self::source(&other_app, settings);
    let release = checked(&other_source).await;
    let error = tokio::task::block_in_place(|| {
        other_source.install(&release, Package::new(installed.package.clone()))
    })
    .unwrap_err();
    assert!(matches!(error, UpdateError::Signature(_)), "{error:?}");
    assert_eq!(std::fs::read(&installed.marker).unwrap(), before);
}
