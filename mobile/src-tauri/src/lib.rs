//! The phone app of AI Chatrooms in Rust (`docs/design-phone.md`, sections
//! 4.1, 6, 7, 12, 16, 17 and 20; phone issue 3.1).
//!
//! The phone app is a second screen of the human. It runs the React UI of
//! `src/` in the phone form, and this crate carries each call of that UI to
//! the running desktop app, through the client of the shared crate
//! (`aichatrooms_remote::client`). The state is on the computer only: the
//! phone stores its key (in the key store of the OS), its list of computers
//! and its own settings, never a room, a message or a transcript (R2).
//!
//! What only this crate does, because the webview renders the text of agents
//! and must not decide it:
//!
//! - **The app lock** ([`lock`]). On by default. While it is locked, each
//!   command is refused before it leaves the phone, and no content goes to
//!   the webview. Only the proof of the user (Face ID, fingerprint or the PIN
//!   of the phone) unlocks it.
//! - **The second question** ([`proof`]). For a risky call (the surface of
//!   the shared crate decides, `surface::needs_proof`), this crate writes the
//!   text of the prompt of the OS from data of the computer, asks for the
//!   proof, and only then makes the `Confirmation` of the call (design 16.1).
//! - **The notices** ([`notices`]). Local notifications, with no room or agent
//!   name by default (design 17).
//! - **The key** ([`keys`]) and the list of computers, with no backup and
//!   with "Start again on this phone" (design 20.1).
//!
//! The parts behind a trait, so that no test touches a key store, a
//! biometric prompt, a notification centre or a network: [`keys`] (the
//! `KeyStore` of the shared crate), [`device::Device`] (the prompt of the OS),
//! [`notices::Notifier`], [`ui::Ui`] (the events to the webview) and the
//! `Network` of the client. [`standin`] is a computer in memory that speaks
//! the frames of the protocol: the tests use it, and the mock computer of a
//! debug build ([`mock`]) answers with it from recorded answers.

// The mock computer is only for a debug build (docs/design-phone.md, section
// 20.3). A release build with the feature stops here, so that no release
// build can hold recorded answers or start with no lock.
#[cfg(all(feature = "mock-computer", not(debug_assertions)))]
compile_error!(
    "the feature `mock-computer` is only for a debug build: a release build of the phone app must not hold the mock computer"
);

mod app;
#[cfg(mobile)]
mod camera;
pub mod clock;
pub mod device;
pub mod keys;
pub mod licences;
pub mod lock;
#[cfg(all(feature = "mock-computer", debug_assertions))]
pub mod mock;
pub mod notices;
pub mod phone;
pub mod plog;
pub mod proof;
pub mod returns;
pub mod scan;
#[cfg(target_os = "android")]
mod screen;
pub mod settings;
/// A computer in memory, for the tests and the mock computer: only in a
/// debug build, so no release build holds it.
#[cfg(debug_assertions)]
pub mod standin;
pub mod ui;

pub use app::run;

/// `true` only in a debug build with the feature `mock-computer`.
pub const MOCK_COMPUTER: bool = cfg!(all(feature = "mock-computer", debug_assertions));

#[cfg(test)]
#[path = "../build/android.rs"]
mod android_build;

#[cfg(test)]
#[path = "../build/notices.rs"]
mod notices_build;

#[cfg(test)]
mod tests {
    use std::path::Path;

    macro_rules! command_list {
        ($($name:ident),* $(,)?) => {
            const COMMANDS: &[&str] = &[$(stringify!($name)),*];
        };
    }

    include!("command_list.rs");

    fn read(relative: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
        std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
    }

    fn version_of(cargo_toml: &str) -> String {
        cargo_toml
            .lines()
            .find_map(|line| {
                line.strip_prefix("version = ")
                    .map(|value| value.trim().trim_matches('"').to_owned())
            })
            .expect("a version line")
    }

    #[test]
    fn the_version_is_the_version_of_the_desktop_app() {
        assert_eq!(
            version_of(&read("Cargo.toml")),
            version_of(&read("../../src-tauri/Cargo.toml")),
            "docs/design-phone.md, section 20.1: the phone app has the version of the desktop app"
        );
    }

    /// A release build must not hold the mock computer (docs/design-phone.md,
    /// section 20.3). The guard is a `compile_error!` for a release build with
    /// the feature, and each place of the mock code also needs
    /// `debug_assertions`. This test keeps both, so that a change of the guard
    /// fails here (a release build is too slow for a unit test).
    #[test]
    fn a_release_build_cannot_hold_the_mock_computer() {
        let lib = read("src/lib.rs");
        assert!(
            lib.contains(
                "#[cfg(all(feature = \"mock-computer\", not(debug_assertions)))]\ncompile_error!("
            ),
            "src/lib.rs lost the compile_error! guard of the mock computer"
        );
        // Each `cfg` that names the feature also needs a debug build, but the
        // guard itself, which is the opposite.
        for file in [
            "src/lib.rs",
            "src/app.rs",
            "src/phone.rs",
            "src/mock.rs",
            "src/camera.rs",
        ] {
            let text = read(file);
            for (index, line) in text.lines().enumerate() {
                if line.contains("feature = \"mock-computer\"")
                    && line.trim_start().starts_with("#[cfg")
                {
                    assert!(
                        line.contains("debug_assertions"),
                        "{file}:{}: a cfg of the mock computer with no debug_assertions: {line}",
                        index + 1
                    );
                }
            }
        }
        assert_eq!(
            super::MOCK_COMPUTER,
            cfg!(feature = "mock-computer"),
            "a test build is a debug build"
        );
        // The computer in memory of the tests is not in a release build.
        assert!(
            lib.contains("#[cfg(debug_assertions)]\npub mod standin;"),
            "src/lib.rs: the module standin needs #[cfg(debug_assertions)]"
        );
    }

    /// The webview gets each command of `command_list.rs`, the two events
    /// of Tauri, and nothing else: no permission of a plugin (design 16.1).
    #[test]
    fn the_capability_grants_the_commands_and_no_plugin() {
        let capability: serde_json::Value =
            serde_json::from_str(&read("capabilities/default.json")).unwrap();
        let granted: Vec<String> = capability["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|permission| permission.as_str().unwrap().to_owned())
            .collect();
        let mut wanted = vec![
            "core:event:allow-listen".to_owned(),
            "core:event:allow-unlisten".to_owned(),
        ];
        wanted.extend(
            COMMANDS
                .iter()
                .map(|name| format!("allow-{}", name.replace('_', "-"))),
        );
        assert_eq!(granted, wanted);
        let mut sorted = COMMANDS.to_vec();
        sorted.sort_unstable();
        assert_eq!(
            sorted, COMMANDS,
            "keep command_list.rs in alphabetical order"
        );
        let entries = std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities"))
            .unwrap()
            .count();
        assert_eq!(entries, 1, "capabilities/ holds only default.json");
    }

    /// The Android project gets no backup (design 20.1): the change of the
    /// manifest of the template of Tauri 2.13.
    #[test]
    fn the_android_manifest_gets_no_backup() {
        let template = r#"<manifest xmlns:android="http://schemas.android.com/apk/res/android">
    <application
        android:icon="@mipmap/ic_launcher"
        android:usesCleartextTraffic="${usesCleartextTraffic}">
        <activity android:name=".MainActivity" />
    </application>
</manifest>"#;
        assert!(!super::android_build::has_no_backup(template));
        let changed = super::android_build::no_backup_manifest(template).unwrap();
        assert!(super::android_build::has_no_backup(&changed));
        for (name, value) in super::android_build::NO_BACKUP_ATTRIBUTES {
            assert_eq!(
                changed.matches(&format!("{name}=\"{value}\"")).count(),
                1,
                "{name}"
            );
        }
        assert!(changed.contains("<activity android:name=\".MainActivity\" />"));
        assert_eq!(
            super::android_build::no_backup_manifest(&changed).as_deref(),
            Some(changed.as_str()),
            "a second build changes nothing"
        );
        let with_backup = template.replace(
            "<application\n",
            "<application\n        android:allowBackup=\"true\"\n",
        );
        assert!(!super::android_build::has_no_backup(&with_backup));
        let fixed = super::android_build::no_backup_manifest(&with_backup).unwrap();
        assert!(super::android_build::has_no_backup(&fixed));
        assert!(fixed.contains("android:allowBackup=\"false\""));
        assert!(!fixed.contains("android:allowBackup=\"true\""));
        assert_eq!(
            super::android_build::no_backup_manifest("<manifest/>"),
            None
        );
        let rules = super::android_build::RULES_XML;
        assert!(changed.contains(&format!("@xml/{}\"", super::android_build::RULES_NAME)));
        assert!(rules.contains("<cloud-backup>") && rules.contains("<device-transfer>"));
        assert!(!rules.contains("<include"));
    }

    /// The notices in the program (#611): only the file of the target of the
    /// build, only in a phone build.
    #[test]
    fn the_notices_of_the_program_are_the_file_of_the_target() {
        use super::notices_build::{FILE, FIRST_LINE, OUT_NAME, check, is_phone_os};
        let android = format!(
            "{FIRST_LINE}AI Chatrooms phone app 1.0.0 (Rust target aarch64-linux-android)\n\nRust crates in the program: 1\n"
        );
        assert_eq!(check(&android, "aarch64-linux-android"), Ok(()));
        let other = check(&android, "x86_64-linux-android").unwrap_err();
        assert!(
            other.contains("pnpm notices -- --target x86_64-linux-android"),
            "{other}"
        );
        assert!(check(&android, "aarch64-apple-ios").is_err());
        let no_first_line = check("Rust crates in the program: 1\n", "aarch64-linux-android");
        assert!(no_first_line.unwrap_err().contains("does not start with"));
        assert!(check("", "aarch64-linux-android").is_err());
        assert!(is_phone_os("android") && is_phone_os("ios"));
        assert!(!is_phone_os("macos") && !is_phone_os("linux") && !is_phone_os("windows"));
        // The path that scripts/third-party-notices.mjs writes (PHONE_OUT)
        // and that the overlay gives to Tauri.
        let overlay = read("tauri.notices.conf.json");
        assert!(
            overlay.contains(&format!("\"{FILE}\": \"THIRD-PARTY-NOTICES.txt\"")),
            "{overlay}"
        );
        // The program reads the copy that build.rs writes.
        assert!(read("src/licences.rs").contains(&format!("\"/{OUT_NAME}\"")));
        let script = read("../../scripts/third-party-notices.mjs");
        assert!(script.contains(&format!("export const FIRST_LINE = \"{FIRST_LINE}\";")));
    }

    /// The content security policy of the phone is the strict policy of the
    /// desktop bundle (design 4.1): `tests/tauri_hardening.rs` of the desktop
    /// crate checks it too.
    #[test]
    fn the_policy_has_no_inline_style_and_no_remote_source() {
        let config: serde_json::Value = serde_json::from_str(&read("tauri.conf.json")).unwrap();
        let csp = &config["app"]["security"]["csp"];
        for (directive, value) in csp.as_object().unwrap() {
            let value = value.as_str().unwrap();
            // Each keyword source is 'self' or 'none': no keyword that
            // permits inline code, `eval` or a hash.
            for source in value.split_whitespace().filter(|s| s.starts_with('\'')) {
                assert!(
                    source == "'self'" || source == "'none'",
                    "{directive}: {value}"
                );
            }
            assert!(
                !value.contains("http:") || value == "ipc: http://ipc.localhost",
                "{directive}"
            );
            assert!(!value.contains("https:"), "{directive}");
        }
        assert_eq!(config["identifier"], "dev.aichatrooms.phone");
        assert_eq!(config["productName"], "AI Chatrooms");
        assert!(config["app"]["withGlobalTauri"].is_null());
    }
}
