//! The camera scan of the pairing code on Android (docs/design-phone.md,
//! sections 8.1 and 19.4; #647).
//!
//! The Kotlin class `ScanPlugin` (in `android/`) shows the camera over the
//! whole screen with CameraX and decodes each frame with ZXing core
//! (`com.google.zxing:core`, Apache-2.0), QR codes only. It uses no Google
//! Play services and no ML Kit, so the scan works on a phone with no Google
//! Play services and sends no data to Google.
//!
//! The Kotlin class gives the same commands and answers as the class of
//! `tauri-plugin-barcode-scanner` that it replaces, so `src/camera.rs` of
//! the phone crate calls it in the same way:
//!
//! - `checkPermissions` (from the `Plugin` class of Tauri): the state of the
//!   camera permission, with no question. The answer has `camera`:
//!   `"granted"`, `"denied"`, `"prompt"` or `"prompt-with-rationale"`.
//! - `requestPermissions`: asks for the camera. The answer has `camera`:
//!   `"granted"` or `"denied"`.
//! - `scan`: reads one QR code. The answer has `content`, the text of the
//!   code. An error when the phone has no camera, no permission, or the
//!   camera did not start, and when a `cancel` ends the scan.
//! - `cancel`: ends the open scan and closes the camera, at any time.
//!
//! This crate has no Rust command and no permission: the webview can call
//! nothing of it. `src/camera.rs` registers the Kotlin class under its own
//! plugin, which also has no permission.

/// The package of the Kotlin class.
pub const ANDROID_PACKAGE: &str = "dev.aichatrooms.scan";

/// The name of the Kotlin class.
pub const ANDROID_CLASS: &str = "ScanPlugin";

/// Loads the Kotlin class for the plugin of `api`, and gives its handle.
///
/// # Errors
///
/// The class did not load.
#[cfg(target_os = "android")]
pub fn register<R: tauri::Runtime>(
    api: &tauri::plugin::PluginApi<R, ()>,
) -> Result<tauri::plugin::PluginHandle<R>, tauri::plugin::mobile::PluginInvokeError> {
    api.register_android_plugin(ANDROID_PACKAGE, ANDROID_CLASS)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "A test fails with a panic.")]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    fn android() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("android")
    }

    fn read(relative: &str) -> String {
        std::fs::read_to_string(android().join(relative)).unwrap()
    }

    /// Each file of the Kotlin library and its Gradle file, with its path.
    fn sources() -> Vec<(PathBuf, String)> {
        fn walk(dir: &Path, found: &mut Vec<(PathBuf, String)>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                if path.is_dir() {
                    if name != "build" && name != ".tauri" {
                        walk(&path, found);
                    }
                } else if name.ends_with(".kt") || name.ends_with(".kts") || name.ends_with(".xml")
                {
                    found.push((path.clone(), std::fs::read_to_string(&path).unwrap()));
                }
            }
        }
        let mut found = Vec::new();
        walk(&android(), &mut found);
        found
    }

    /// The groups of the libraries of Google Play services, ML Kit and
    /// their transport of data to Google. No file of the plugin names one.
    const GOOGLE: &[&str] = &[
        "com.google.android.gms",
        "com.google.mlkit",
        "com.google.android.odml",
        "com.google.android.datatransport",
        "com.google.firebase",
    ];

    fn google_names(files: &[(PathBuf, String)]) -> Vec<String> {
        files
            .iter()
            .flat_map(|(path, text)| {
                GOOGLE
                    .iter()
                    .filter(|group| text.contains(*group))
                    .map(move |group| format!("{}: {group}", path.display()))
            })
            .collect()
    }

    /// The Kotlin file declares the class with this package and name, so
    /// that Tauri finds it.
    #[test]
    fn the_names_are_the_names_of_the_kotlin_class() {
        let kotlin = read("src/main/java/ScanPlugin.kt");
        assert!(kotlin.contains(&format!("package {ANDROID_PACKAGE}\n")));
        assert!(kotlin.contains(&format!("class {ANDROID_CLASS}(")));
    }

    /// #647: the plugin uses no library of Google Play services or ML Kit,
    /// and decodes with ZXing core at a fixed version.
    #[test]
    fn the_plugin_names_no_library_of_google_play_services_or_ml_kit() {
        let files = sources();
        assert!(files.len() >= 4, "the walk found the files: {files:?}");
        assert_eq!(google_names(&files), Vec::<String>::new());
        let gradle = read("build.gradle.kts");
        assert!(gradle.contains("implementation(\"com.google.zxing:core:3.5.3\")"));
        // The check finds a changed copy.
        let mut changed = files.clone();
        changed[0]
            .1
            .push_str("\nimport com.google.mlkit.vision.common.InputImage\n");
        assert_eq!(google_names(&changed).len(), 1);
    }
}
