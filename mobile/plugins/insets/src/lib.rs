//! The insets of the Android window for the phone app (docs/design-phone.md,
//! section 14.1).
//!
//! The app draws edge to edge on each Android version, and Android does not
//! resize the window for the keyboard of an edge-to-edge app. The Kotlin
//! class `InsetsPlugin` (in `android/`) listens to the insets of the content
//! view of the activity: the system bars, the display cutout and the keyboard
//! (IME). At each change it sets them as the padding of that view, so the
//! webview is never under a bar, the cutout or the keyboard. The page then
//! adds no space of its own (`data-insets="native"`, `src/phone/insets.ts`).
//!
//! The plugin has no command and no permission: the webview can call nothing
//! of it, and the Rust of the phone does not call it either. It only loads
//! the Kotlin class.

use tauri::Runtime;
use tauri::plugin::{Builder, TauriPlugin};

/// The plugin. On Android it loads the Kotlin class; on another system it
/// does nothing.
pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("aichatrooms-insets")
        .setup(|_app, _api| {
            #[cfg(target_os = "android")]
            _api.register_android_plugin("dev.aichatrooms.insets", "InsetsPlugin")?;
            Ok(())
        })
        .build()
}
