//! Architecture rules that the compiler does not check (`docs/design.md`,
//! sections 1 and 3.2). The test reads the source files as text.
//!
//! 1. The texts `claude` and `codex` (in any case) do not occur in `hub/`,
//!    `supervisor/`, `bus_mcp/`, `store/` or `model/`. A provider is a
//!    `ProviderId` value, never a literal.
//! 2. An `INSERT`, `UPDATE` or `DELETE` on a hub table (`rooms`, `members`,
//!    `messages`, `deliveries`) occurs only in `store/hub.rs`.
//! 3. The keyword `unsafe` and `cfg(target_os` occur only in
//!    `process/platform.rs`. Line comments are not read for this rule.

use std::fs;
use std::path::{Path, PathBuf};

/// The directories that must not name a provider.
const PROVIDER_FREE: &[&str] = &["hub", "supervisor", "bus_mcp", "store", "model"];

/// The tables that only `HubWriter` writes.
const HUB_TABLES: &[&str] = &["rooms", "members", "messages", "deliveries"];

/// The only file that writes the hub tables.
const HUB_WRITER_FILE: &str = "store/hub.rs";

/// The only file with platform-specific process code.
const PLATFORM_FILE: &str = "process/platform.rs";

fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// Each `.rs` file under `dir`, with its path relative to `src/` (with `/`).
fn rust_files(dir: &Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let relative = path
                    .strip_prefix(src_dir())
                    .unwrap()
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                files.push((relative, fs::read_to_string(&path).unwrap()));
            }
        }
    }
    files.sort();
    files
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The text of a source line without its line comment. A `//` in a string
/// also cuts the line: this gives fewer hits, never more.
fn code_of(line: &str) -> &str {
    line.split_once("//").map_or(line, |(code, _)| code)
}

/// Tells if `word` occurs in `text` as a whole word.
fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(start, _)| {
        let before = text[..start].chars().next_back();
        let after = text[start + word.len()..].chars().next();
        !before.is_some_and(is_ident_char) && !after.is_some_and(is_ident_char)
    })
}

/// Rule 1: each line that names a provider.
fn provider_names(source: &str) -> Vec<String> {
    source
        .lines()
        .filter(|line| {
            let lower = line.to_lowercase();
            lower.contains("claude") || lower.contains("codex")
        })
        .map(str::to_owned)
        .collect()
}

/// Rule 2: each write to a hub table. The SQL keyword and the table name can
/// be on two lines, so the check reads the text with each run of white space
/// as one space.
fn hub_table_writes(source: &str) -> Vec<String> {
    let flat = source
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let mut hits = Vec::new();
    for table in HUB_TABLES {
        for pattern in [
            format!("insert into {table}"),
            format!("insert or ignore into {table}"),
            // Also matches `INSERT OR REPLACE INTO`.
            format!("replace into {table}"),
            format!("update {table}"),
            format!("delete from {table}"),
        ] {
            if has_word(&flat, &pattern) {
                hits.push(pattern);
            }
        }
    }
    hits
}

/// Rule 3: each line with `unsafe` or `cfg(target_os` in code.
fn platform_code(source: &str) -> Vec<String> {
    source
        .lines()
        .filter(|line| {
            let code = code_of(line);
            has_word(code, "unsafe") || code.replace(' ', "").contains("cfg(target_os")
        })
        .map(str::to_owned)
        .collect()
}

#[test]
fn no_provider_name_in_the_provider_free_modules() {
    let mut errors = Vec::new();
    for dir in PROVIDER_FREE {
        let files = rust_files(&src_dir().join(dir));
        assert!(!files.is_empty(), "src/{dir} has Rust files");
        for (file, source) in files {
            for line in provider_names(&source) {
                errors.push(format!("{file}: {}", line.trim()));
            }
        }
    }
    assert!(
        errors.is_empty(),
        "a provider name occurs where none may occur (docs/design.md, section 1):\n{}",
        errors.join("\n")
    );
}

#[test]
fn only_store_hub_rs_writes_the_hub_tables() {
    let files = rust_files(&src_dir());
    assert!(
        files.iter().any(|(file, _)| file == HUB_WRITER_FILE),
        "{HUB_WRITER_FILE} exists"
    );
    let mut errors = Vec::new();
    for (file, source) in files {
        if file == HUB_WRITER_FILE {
            continue;
        }
        for hit in hub_table_writes(&source) {
            errors.push(format!("{file}: {hit}"));
        }
    }
    assert!(
        errors.is_empty(),
        "a write to a hub table outside {HUB_WRITER_FILE} (docs/design.md, section 3.2):\n{}",
        errors.join("\n")
    );
}

#[test]
fn only_process_platform_rs_has_unsafe_or_cfg_target_os() {
    let files = rust_files(&src_dir());
    assert!(
        files.iter().any(|(file, _)| file == PLATFORM_FILE),
        "{PLATFORM_FILE} exists"
    );
    let mut errors = Vec::new();
    for (file, source) in files {
        if file == PLATFORM_FILE {
            continue;
        }
        for line in platform_code(&source) {
            errors.push(format!("{file}: {}", line.trim()));
        }
    }
    assert!(
        errors.is_empty(),
        "platform-specific code outside {PLATFORM_FILE} (docs/design.md, section 1):\n{}",
        errors.join("\n")
    );
}

#[test]
fn the_crate_lint_denies_unsafe_code() {
    let manifest =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).unwrap();
    assert!(
        manifest.contains("unsafe_code = \"deny\""),
        "Cargo.toml sets the lint unsafe_code to deny"
    );
}

// The checkers themselves. Each rule must find a violation, so that the tests
// above cannot pass on an empty result.

#[test]
fn the_provider_check_finds_a_name_in_any_case() {
    assert_eq!(provider_names("let p = \"Claude\";\nok\n").len(), 1);
    assert_eq!(provider_names("// CODEX in a comment").len(), 1);
    assert!(provider_names("let provider = id;").is_empty());
}

#[test]
fn the_hub_table_check_finds_each_kind_of_write() {
    assert_eq!(
        hub_table_writes("sqlx::query(\"INSERT INTO rooms (id)\")"),
        ["insert into rooms"]
    );
    assert_eq!(
        hub_table_writes("\"UPDATE\n    deliveries SET\""),
        ["update deliveries"]
    );
    assert_eq!(
        hub_table_writes("DELETE FROM messages"),
        ["delete from messages"]
    );
    assert_eq!(
        hub_table_writes("insert or replace into members"),
        ["replace into members"]
    );
    // Other tables and reads are not hits.
    assert!(hub_table_writes("INSERT INTO turns; SELECT * FROM rooms").is_empty());
    assert!(hub_table_writes("UPDATE rooms_archive").is_empty());
    assert!(hub_table_writes("INSERT INTO child_processes").is_empty());
}

#[test]
fn the_platform_check_finds_unsafe_and_cfg_target_os() {
    assert_eq!(platform_code("let x = unsafe { f() };").len(), 1);
    assert_eq!(platform_code("#[cfg( target_os = \"macos\")]").len(), 1);
    assert_eq!(platform_code("#[cfg(target_os = \"linux\")]").len(), 1);
    // The lint name, a comment and an identifier are not hits.
    assert!(platform_code("#[allow(unsafe_code)]").is_empty());
    assert!(platform_code("// no unsafe here").is_empty());
    assert!(platform_code("let unsafe_count = 1;").is_empty());
}
