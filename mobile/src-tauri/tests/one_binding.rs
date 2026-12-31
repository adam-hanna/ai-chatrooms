//! The one exception of the phone crate to the rule of `AGENTS.md` on
//! unchecked code (owner decision of 30 December 2026, issue #613): the
//! binding macro of Tauri for an iOS plugin in `src/ios_binding.rs`, and
//! nothing else there. The forbid lint of `Cargo.toml` does not report code
//! that a macro of another crate makes, so this test keeps the macro in that
//! one file.

use std::path::{Path, PathBuf};

/// The keyword of unchecked code, made at run time so that this file does
/// not hold it.
fn keyword() -> String {
    ["un", "safe"].concat()
}

/// The name of the binding macro of Tauri, made the same way.
fn binding_macro() -> String {
    ["ios_plugin", "_binding"].concat()
}

const BINDING_FILE: &str = "src/ios_binding.rs";

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Each `.rs` file of the crate: `src/`, `tests/` and `build.rs`. Not the
/// build folder and not the generated projects.
fn rust_files() -> Vec<PathBuf> {
    fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                found.push(path);
            }
        }
    }
    let mut found = vec![root().join("build.rs")];
    walk(&root().join("src"), &mut found);
    walk(&root().join("tests"), &mut found);
    found
}

/// True when `text` holds `word` as a whole word.
fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        let part = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        !part(before) && !part(after)
    })
}

#[test]
fn only_the_binding_file_has_the_macro_or_unchecked_code() {
    let files = rust_files();
    assert!(files.len() > 10, "the walk found the files: {files:?}");
    let binding = root().join(BINDING_FILE);
    assert!(files.contains(&binding), "{BINDING_FILE} exists");
    let mut wrong = Vec::new();
    for file in &files {
        if *file == binding {
            continue;
        }
        let text = std::fs::read_to_string(file).unwrap();
        if has_word(&text, &keyword()) || text.contains(&binding_macro()) {
            wrong.push(file.strip_prefix(root()).unwrap().display().to_string());
        }
    }
    assert!(
        wrong.is_empty(),
        "only {BINDING_FILE} may use the binding macro or unchecked code \
         (owner decision of 30 December 2026, issue #613): {wrong:?}"
    );
}

#[test]
fn the_binding_file_holds_the_one_macro_call_and_comments() {
    let text = std::fs::read_to_string(root().join(BINDING_FILE)).unwrap();
    let code: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("//"))
        .collect();
    assert_eq!(
        code,
        [format!(
            "tauri::{}!(init_plugin_barcode_scanner);",
            binding_macro()
        )],
        "{BINDING_FILE} holds only the macro call and comments"
    );
    assert!(
        text.contains("30 December 2026") && text.contains("#613"),
        "the comment names the owner decision and the issue"
    );
}

#[test]
fn only_the_camera_includes_the_binding_file() {
    let users: Vec<PathBuf> = rust_files()
        .iter()
        .filter(|file| {
            std::fs::read_to_string(file)
                .unwrap()
                .contains("include!(\"ios_binding.rs\")")
        })
        .cloned()
        .collect();
    assert_eq!(users, [root().join("src").join("camera.rs")]);
}

#[test]
fn the_word_check_finds_a_whole_word_only() {
    let word = keyword();
    assert!(has_word(&format!("{word} fn x()"), &word));
    assert!(has_word(&format!("a `{word}` block"), &word));
    assert!(!has_word(&format!("not_{word}_here"), &word));
    assert!(!has_word(&format!("{word}ty"), &word));
}
