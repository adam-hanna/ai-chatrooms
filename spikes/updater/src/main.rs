//! Throwaway spike of issue #485: does an app with an ad-hoc signature update
//! itself on macOS? It opens no window. It reads its config (the path in
//! `SPIKE_CONFIG`, else `spike.json` next to the bundle, else the file that
//! `run.mjs manual` writes) and appends one JSON line for each step to the log
//! file that the config names.

use std::ffi::CString;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tauri::{AppHandle, Url};
use tauri_plugin_updater::UpdaterExt;

/// The version of the bundle (`--config` of the build sets it).
static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();

unsafe extern "C" {
    // Not in a public header. The spike uses it to see which process macOS
    // holds responsible for the folder permissions of this one.
    fn responsibility_get_pid_responsible_for_pid(pid: libc::pid_t) -> libc::pid_t;
}

fn bundle() -> PathBuf {
    let exe = std::env::current_exe().expect("current_exe");
    exe.ancestors().nth(3).expect("a bundle").to_path_buf()
}

fn config() -> Value {
    let beside = bundle().parent().expect("a parent").join("spike.json");
    let path = match std::env::var_os("SPIKE_CONFIG") {
        Some(path) => PathBuf::from(path),
        None if beside.exists() => beside,
        None => PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/run/manual.json")),
    };
    serde_json::from_slice(&std::fs::read(path).expect("spike.json")).expect("JSON")
}

fn log(config: &Value, step: &str, data: Value) {
    let at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let line = json!({ "at": at as u64, "version": VERSION.get(), "step": step, "data": data });
    let path = config["log"].as_str().expect("log");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).expect("log file");
    writeln!(file, "{line}").expect("write");
}

fn quarantine(path: &Path) -> Option<String> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let name = c"com.apple.quarantine";
    let mut buffer = [0u8; 512];
    let n = unsafe { libc::getxattr(path.as_ptr(), name.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len(), 0, 0) };
    (n >= 0).then(|| String::from_utf8_lossy(&buffer[..n as usize]).into_owned())
}

fn swap(a: &Path, b: &Path) -> std::io::Result<()> {
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// The checks before the plugin installs. On `PermissionDenied` the plugin
/// shows a dialog for an administrator password. The spike must not do that,
/// so it stops here when its own swap fails.
/// The second value tells if an install by the plugin cannot reach that dialog.
fn preflight(bundle: &Path) -> (Value, bool, bool) {
    let parent = bundle.parent().expect("a parent");
    let writable = |p: &Path| {
        let p = CString::new(p.as_os_str().as_bytes()).expect("path");
        unsafe { libc::access(p.as_ptr(), libc::W_OK) == 0 }
    };
    let open_plist = std::fs::OpenOptions::new().write(true).open(bundle.join("Contents/Info.plist"));
    let probe = parent.join(".spike-probe");
    let trial = std::fs::create_dir(&probe)
        .and_then(|()| swap(bundle, &probe))
        .and_then(|()| swap(bundle, &probe));
    let _ = std::fs::remove_dir(&probe);
    let ok = trial.is_ok();
    let no_dialog = !matches!(&trial, Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied);
    let shown = |e: std::io::Error| format!("{:?}: {e}", e.kind());
    (
        json!({
            "parentWritable": writable(parent), "bundleWritable": writable(bundle),
            "openInfoPlistForWrite": open_plist.map(|_| "ok").unwrap_or_else(|e| shown(e).leak()),
            "trialSwap": trial.map(|()| "ok").unwrap_or_else(|e| shown(e).leak()),
        }),
        ok,
        no_dialog,
    )
}

async fn update(app: AppHandle, config: Value) -> Result<(), String> {
    let text = |e: &dyn std::fmt::Display| e.to_string();
    let (checks, ok, no_dialog) = preflight(&bundle());
    log(&config, "preflight", checks);
    if !ok && !(no_dialog && config["forceInstall"] == json!(true)) {
        return Err("the preflight refuses the install".to_owned());
    }
    let endpoint: Url = config["endpoint"].as_str().expect("endpoint").parse().map_err(|e| text(&e))?;
    let updater = app
        .updater_builder()
        .timeout(Duration::from_secs(60))
        .endpoints(vec![endpoint])
        .and_then(tauri_plugin_updater::UpdaterBuilder::build)
        .map_err(|e| text(&e))?;
    let found = updater.check().await.map_err(|e| text(&e))?;
    let Some(update) = found else {
        log(&config, "no-update", Value::Null);
        return Ok(());
    };
    log(&config, "found", json!({ "version": update.version }));
    let bytes = update.download(|_, _| {}, || {}).await.map_err(|e| format!("download: {e}"))?;
    log(&config, "downloaded", json!({ "bytes": bytes.len() }));
    update.install(bytes).map_err(|e| format!("install: {e}"))?;
    log(&config, "installed", json!({ "quarantine": quarantine(&bundle()) }));
    app.restart();
}

/// The certificate case of `run.mjs cert`: 0.0.1 adds an item to a keychain
/// that the script made for this run (never the login keychain), and 0.0.2
/// reads it. User interaction is off, so the system shows no dialog: a read
/// that needs a person fails with errSecInteractionNotAllowed (-25308).
fn keychain(config: &Value, version: &str) {
    use security_framework::os::macos::keychain::SecKeychain;
    use security_framework::os::macos::passwords::find_generic_password;
    let settings = &config["keychain"];
    let service = settings["service"].as_str().expect("service");
    let shown = |e: security_framework::base::Error| format!("{e} ({})", e.code());
    let result = (|| {
        let _lock = SecKeychain::disable_user_interaction().map_err(shown)?;
        let mut chain = SecKeychain::open(settings["path"].as_str().expect("path")).map_err(shown)?;
        chain.unlock(settings["password"].as_str()).map_err(shown)?;
        if version == "0.0.1" {
            chain.add_generic_password(service, "spike", b"secret").map_err(shown)?;
        }
        let (password, _) = find_generic_password(Some(&[chain]), service, "spike").map_err(shown)?;
        Ok::<_, String>(format!("read {} bytes", password.len()))
    })();
    log(config, "keychain", json!({ "result": result.unwrap_or_else(|e| e) }));
}

fn main() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let version = VERSION.get_or_init(|| app.package_info().version.to_string());
            let config = config();
            let pid = std::process::id() as libc::pid_t;
            log(&config, "start", json!({
                "pid": pid,
                "ppid": unsafe { libc::getppid() },
                "responsiblePid": unsafe { responsibility_get_pid_responsible_for_pid(pid) },
                "bundle": bundle(),
                "quarantine": quarantine(&bundle()),
                "markInEnvironment": std::env::var("SPIKE_MARK").ok(),
            }));
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                if config["keychain"].is_object() {
                    keychain(&config, version);
                }
                // Optional: read one folder that macOS protects. Only a person
                // turns this on (`run.mjs manual`), because macOS can show a
                // dialog. A read that waits for a person takes seconds.
                if let Some(folder) = config["readFolder"].as_str() {
                    let begin = std::time::Instant::now();
                    let result = match std::fs::read_dir(folder) {
                        Ok(entries) => format!("ok, {} entries", entries.count()),
                        Err(error) => error.to_string(),
                    };
                    let ms = begin.elapsed().as_millis() as u64;
                    log(&config, "read-folder", json!({ "result": result, "ms": ms }));
                }
                if version == "0.0.1" && config["update"] == json!(true) {
                    if let Err(error) = update(handle.clone(), config.clone()).await {
                        log(&config, "error", json!(error));
                    }
                }
                let seconds = config["liveSeconds"].as_u64().unwrap_or(3);
                std::thread::sleep(Duration::from_secs(seconds));
                log(&config, "exit", Value::Null);
                handle.exit(0);
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("the spike app");
    app.run(|_, event| {
        if let tauri::RunEvent::ExitRequested { api, code: None, .. } = event {
            api.prevent_exit();
        }
    });
}
