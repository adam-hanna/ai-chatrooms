//! Build script of the phone app: the Tauri context, the permission of each
//! command of `src/command_list.rs`, and the change of the Android project
//! for "no backup" (docs/design-phone.md, section 20.1).

/// Makes `COMMANDS` from the list in `src/command_list.rs`.
macro_rules! command_list {
    ($($name:ident),* $(,)?) => {
        /// The Tauri commands of the phone app. Tauri makes an
        /// `allow-<command>` permission for each one;
        /// `capabilities/default.json` grants them.
        const COMMANDS: &[&str] = &[$(stringify!($name)),*];
    };
}

include!("src/command_list.rs");

mod android {
    include!("build/android.rs");
}

/// Changes the manifest of the Android project, when this build is for it.
/// The build fails when the change is not in the manifest after it: no build
/// of the app has the backup on in silence. A build with no project (for
/// example `cargo check` of CI for the Android target) changes nothing and
/// says so.
#[allow(
    clippy::panic,
    reason = "A build script reports a failure with a panic."
)]
fn android_no_backup() {
    println!("cargo:rerun-if-env-changed=TAURI_ANDROID_PROJECT_PATH");
    println!("cargo:rerun-if-changed=build/android.rs");
    let Some(project) = std::env::var_os("TAURI_ANDROID_PROJECT_PATH") else {
        println!(
            "cargo:warning=no Android project (TAURI_ANDROID_PROJECT_PATH): the backup settings of the manifest are not written in this build"
        );
        return;
    };
    let project = std::path::PathBuf::from(project);
    let manifest_path = project.join("app/src/main/AndroidManifest.xml");
    let rules_dir = project.join("app/src/main/res/xml");
    let rules_path = rules_dir.join(format!("{}.xml", android::RULES_NAME));
    // A new project (`tauri android init`) writes these files again: the
    // build script then runs again.
    println!("cargo:rerun-if-changed={}", manifest_path.display());
    println!("cargo:rerun-if-changed={}", rules_path.display());
    let manifest = std::fs::read_to_string(&manifest_path)
        .unwrap_or_else(|error| panic!("cannot read the Android manifest: {error}"));
    let changed = android::no_backup_manifest(&manifest)
        .unwrap_or_else(|| panic!("the Android manifest has no <application> tag"));
    if changed != manifest {
        std::fs::write(&manifest_path, &changed)
            .unwrap_or_else(|error| panic!("cannot write the Android manifest: {error}"));
    }
    std::fs::create_dir_all(&rules_dir)
        .unwrap_or_else(|error| panic!("cannot make the folder of the backup rules: {error}"));
    // Only a changed file is written, so that the line `rerun-if-changed`
    // does not run this script at each build.
    if std::fs::read_to_string(&rules_path).ok().as_deref() != Some(android::RULES_XML) {
        std::fs::write(&rules_path, android::RULES_XML)
            .unwrap_or_else(|error| panic!("cannot write the backup rules: {error}"));
    }
    // Read both files again: the build stops when the change is not there.
    let written = std::fs::read_to_string(&manifest_path)
        .unwrap_or_else(|error| panic!("cannot read the Android manifest again: {error}"));
    if !android::has_no_backup(&written) {
        panic!("the Android manifest does not have the backup settings after the change");
    }
    if std::fs::read_to_string(&rules_path).ok().as_deref() != Some(android::RULES_XML) {
        panic!("the backup rules are not in the Android project after the change");
    }
}

#[allow(
    clippy::panic,
    reason = "A build script reports a failure with a panic."
)]
fn main() {
    println!("cargo:rerun-if-changed=src/command_list.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        android_no_backup();
    }
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .unwrap_or_else(|error| panic!("tauri-build failed: {error:#}"));
}
