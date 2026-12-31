//! Builds the plugin: Tauri puts the Kotlin library of `android/` into the
//! Android project of the app. No Rust command, so no permission.

#[allow(
    clippy::panic,
    reason = "A build script reports a failure with a panic."
)]
fn main() {
    if let Err(error) = tauri_plugin::Builder::new(&[])
        .android_path("android")
        .try_build()
    {
        panic!("the scan plugin did not build: {error}");
    }
}
