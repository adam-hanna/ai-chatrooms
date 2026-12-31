//! The two places of the phone crate where a macro of Tauri expands
//! unchecked code (`AGENTS.md`, the rule on unchecked code;
//! `docs/design-phone.md`, section 19.4):
//!
//! - the entry point on `run` in `src/app.rs`. Each Tauri phone app needs
//!   it, and the crate has had it since phone issue 3.1.
//! - the binding of the Swift class of the barcode plugin in
//!   `src/ios_binding.rs` (owner decision of 30 December 2026, issue #613).
//!
//! The forbid lint of `Cargo.toml` refuses unchecked code that is written
//! in the crate, but not code that a macro of another crate makes. So this
//! test reads each `.rs` file of the crate folder (but `target/` and
//! `gen/`) and of the local plugins in `mobile/plugins/` (our own code in
//! the workspace of the phone app) as text, and keeps these macros in their
//! places. It also refuses
//! each other way to bring code in: an include or a path attribute that is
//! not in the allow list, the inner macros of Tauri and of swift-rs, a new
//! direct dependency, and a direct dependency in another table (#647: the
//! Android library of the barcode plugin decodes with ML Kit, so that
//! plugin stays an iOS dependency).
//!
//! The words that the test looks for are made at run time, so that this
//! file does not hold them.

use std::path::{Path, PathBuf};

fn word(parts: &[&str]) -> String {
    parts.concat()
}

fn keyword() -> String {
    word(&["un", "safe"])
}

fn binding_macro() -> String {
    word(&["ios_plugin", "_binding"])
}

fn entry_macro() -> String {
    word(&["mobile_entry", "_point"])
}

/// The names that only the expansion of the two macros may hold: the inner
/// macros of Tauri and of tao, and the crate of the Swift binding.
fn inner_names() -> Vec<String> {
    vec![
        word(&["swift", "_rs"]),
        word(&["android", "_binding"]),
        word(&["android", "_fn"]),
    ]
}

const BINDING_FILE: &str = "src/ios_binding.rs";
const ENTRY_FILE: &str = "src/app.rs";

/// Each include of the crate: the file, the macro and its argument. An
/// argument that is not a string literal is compared as written, up to the
/// first `)`: the licence notices (#611) are a text of `OUT_DIR` that
/// `build.rs` copies, and `include_str` makes a string, not code.
const INCLUDES: &[(&str, &str, &str)] = &[
    ("build.rs", "", "src/command_list.rs"),
    ("build.rs", "", "build/android.rs"),
    ("build.rs", "", "build/notices.rs"),
    ("src/lib.rs", "", "command_list.rs"),
    ("src/app.rs", "", "command_list.rs"),
    ("src/camera.rs", "", "ios_binding.rs"),
    ("src/mock.rs", "_str", "../fixtures/computer.json"),
    ("src/licences.rs", "_str", "concat!(env!(\"OUT_DIR\""),
];

/// Each path attribute of the crate: the file and the path.
const PATHS: &[(&str, &str)] = &[
    ("src/lib.rs", "../build/android.rs"),
    ("src/lib.rs", "../build/notices.rs"),
];

/// The direct dependencies of `Cargo.toml`, each as `<table>: <package>`.
/// A new crate can bring a macro that makes unchecked code, so it changes
/// this list. The table counts too (#647): the barcode plugin is only for
/// iOS (its Android library decodes with ML Kit), the scan plugin only for
/// Android, and `toml` only for the tests.
const DEPENDENCIES: &[&str] = &[
    "build-dependencies: tauri-build",
    "dependencies: aichatrooms-remote",
    "dependencies: iroh",
    "dependencies: serde",
    "dependencies: serde_json",
    "dependencies: tauri",
    "dependencies: tauri-plugin-notification",
    "dependencies: tokio",
    "dependencies: tracing",
    "dependencies: tracing-subscriber",
    "dev-dependencies: aichatrooms-remote",
    "dev-dependencies: tempfile",
    "dev-dependencies: tokio",
    "dev-dependencies: toml",
    r#"target.cfg(any(target_os = "android", target_os = "ios")).dependencies: keyring-core"#,
    r#"target.cfg(any(target_os = "android", target_os = "ios")).dependencies: tauri-plugin-biometric"#,
    r#"target.cfg(any(target_os = "android", target_os = "linux", target_vendor = "apple")).dependencies: rustix"#,
    r#"target.cfg(target_os = "android").dependencies: android-native-keyring-store"#,
    r#"target.cfg(target_os = "android").dependencies: jni"#,
    r#"target.cfg(target_os = "android").dependencies: tauri-plugin-aichatrooms-insets"#,
    r#"target.cfg(target_os = "android").dependencies: tauri-plugin-aichatrooms-scan"#,
    r#"target.cfg(target_os = "ios").dependencies: apple-native-keyring-store"#,
    r#"target.cfg(target_os = "ios").dependencies: tauri-plugin-barcode-scanner"#,
];

/// The direct dependencies of [`DEPENDENCIES`] with fixed features and no
/// default features: the name, the features, and the reason.
const FIXED_FEATURES: &[(&str, &[&str], &str)] = &[(
    "rustix",
    &["time"],
    "the safe clock_gettime of the boot clock of the app lock \
     (src/clock.rs, docs/design-phone.md section 16.1, issue 5.1)",
)];

/// The direct dependencies of each local plugin in `mobile/plugins/`.
const PLUGIN_DEPENDENCIES: &[&str] = &["tauri", "tauri-plugin"];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The folder of each local plugin (`mobile/plugins/<name>`).
fn plugin_folders() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = std::fs::read_dir(root().join("../plugins"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .collect();
    folders.sort();
    folders
}

/// Each `.rs` file of the crate folder and of each local plugin, but their
/// build folders and the generated projects, with its path from the crate
/// folder (with `/`; a plugin file starts with `../plugins/`).
fn rust_files() -> Vec<(String, String)> {
    fn walk(base: &Path, dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                if dir == base && (name == "target" || name == "gen") {
                    continue;
                }
                walk(base, &path, found);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    walk(&root(), &root(), &mut found);
    for folder in plugin_folders() {
        walk(&folder, &folder, &mut found);
    }
    found
        .into_iter()
        .map(|path| {
            let name = match path.strip_prefix(root()) {
                Ok(relative) => relative.to_path_buf(),
                Err(_) => Path::new("../plugins")
                    .join(path.strip_prefix(root().join("../plugins")).unwrap()),
            };
            let name = name
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            (name, std::fs::read_to_string(&path).unwrap())
        })
        .collect()
}

fn is_part(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The start of each place where `text` holds `word` as a whole word.
fn word_starts(text: &str, word: &str) -> Vec<usize> {
    text.match_indices(word)
        .filter(|(at, _)| {
            !text[..*at].chars().next_back().is_some_and(is_part)
                && !text[at + word.len()..].chars().next().is_some_and(is_part)
        })
        .map(|(at, _)| at)
        .collect()
}

fn has_word(text: &str, word: &str) -> bool {
    !word_starts(text, word).is_empty()
}

fn compact(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Each problem of one file with an include: a call of an include macro
/// that is not in [`INCLUDES`] (compared with no white space, up to the
/// first `)`), or a use of an include macro under another name.
fn include_problems(name: &str, text: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let base = word(&["inc", "lude"]);
    for suffix in ["", "_str", "_bytes"] {
        let macro_name = format!("{base}{suffix}");
        for at in word_starts(text, &macro_name) {
            let after = compact(&text[at + macro_name.len()..]);
            let before = compact(&text[..at]);
            if let Some(call) = after.strip_prefix('!') {
                let call = call.split(')').next().unwrap_or_default();
                let allowed = INCLUDES.iter().any(|(file, kind, arg)| {
                    *file == name
                        && *kind == suffix
                        && (call == format!("(\"{arg}\"")
                            || (arg.contains('!') && call == format!("({arg}")))
                });
                if !allowed {
                    problems.push(format!("{name}: {macro_name}!{call})"));
                }
            } else if before.ends_with("::") || before.ends_with('{') || after.starts_with("as") {
                problems.push(format!("{name}: {macro_name} under another name"));
            }
        }
    }
    problems
}

/// Each path attribute of one file that is not in [`PATHS`].
fn path_problems(name: &str, text: &str) -> Vec<String> {
    let text = compact(text);
    let key = word(&["pa", "th="]);
    text.match_indices(&key)
        .filter(|(at, _)| text[..*at].ends_with(['[', '(', ',']))
        .filter_map(|(at, _)| {
            let value = text[at + key.len()..].split('"').nth(1).unwrap_or_default();
            let allowed = PATHS
                .iter()
                .any(|(file, path)| *file == name && *path == value);
            (!allowed).then(|| format!("{name}: path attribute {value:?}"))
        })
        .collect()
}

/// Each problem of the crate. Each test below also runs this on a changed
/// copy of the files, to show that it finds the change.
fn problems(files: &[(String, String)]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut binding_calls = Vec::new();
    let mut entry_calls = Vec::new();
    for (name, text) in files {
        if name != BINDING_FILE && has_word(text, &keyword()) {
            problems.push(format!("{name}: the keyword of unchecked code"));
        }
        for _ in word_starts(text, &binding_macro()) {
            binding_calls.push(name.clone());
        }
        for _ in word_starts(text, &entry_macro()) {
            entry_calls.push(name.clone());
        }
        for inner in inner_names() {
            if has_word(text, &inner) {
                problems.push(format!("{name}: {inner}"));
            }
        }
        if word_starts(text, "swift")
            .iter()
            .any(|at| compact(&text[at + "swift".len()..]).starts_with('!'))
        {
            problems.push(format!("{name}: the inner macro of the Swift binding"));
        }
        problems.extend(include_problems(name, text));
        problems.extend(path_problems(name, text));
    }
    if binding_calls != [BINDING_FILE] {
        problems.push(format!(
            "the binding macro must be once in {BINDING_FILE}: {binding_calls:?}"
        ));
    }
    if entry_calls != [ENTRY_FILE] {
        problems.push(format!(
            "the entry point must be once in {ENTRY_FILE}: {entry_calls:?}"
        ));
    }
    if let Some((_, text)) = files.iter().find(|(name, _)| name == ENTRY_FILE) {
        let expected = format!("#[cfg_attr(mobile,tauri::{})]\npubfnrun()", entry_macro());
        let code = text.lines().map(compact).collect::<Vec<_>>().join("\n");
        if !code.contains(&expected) {
            problems.push(format!("{ENTRY_FILE}: the entry point is not on `run`"));
        }
    }
    if let Some((_, text)) = files.iter().find(|(name, _)| name == BINDING_FILE) {
        let code: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with("//"))
            .collect();
        if code
            != [format!(
                "tauri::{}!(init_plugin_barcode_scanner);",
                binding_macro()
            )]
        {
            problems.push(format!("{BINDING_FILE} holds other code: {code:?}"));
        }
        if !(text.contains("30 December 2026") && text.contains("#613")) {
            problems.push(format!(
                "{BINDING_FILE}: the comment does not name the decision"
            ));
        }
    } else {
        problems.push(format!("{BINDING_FILE} is missing"));
    }
    problems
}

#[test]
fn the_two_macros_stay_in_their_places_and_nothing_else_brings_code_in() {
    let files = rust_files();
    assert!(files.len() > 10, "the walk found the files: {files:?}");
    assert!(files.iter().any(|(name, _)| name == "build/android.rs"));
    for plugin in ["insets", "scan"] {
        assert!(
            files
                .iter()
                .any(|(name, _)| *name == format!("../plugins/{plugin}/src/lib.rs")),
            "the walk reads the local plugin {plugin}"
        );
    }
    let found = problems(&files);
    assert!(
        found.is_empty(),
        "the two places of unchecked code from a macro of Tauri, and the \
         allow lists of this test (AGENTS.md; design-phone 19.4): {found:?}"
    );
}

/// Each direct dependency of the manifest `text`, as `<table>: <package>`:
/// each kind (normal, build, dev; the spelling with `_` counts as the one
/// with `-`) and each target (`target.<cfg>.<kind>`). A renamed dependency
/// gives the name of its package.
fn dependency_tables(text: &str) -> Vec<String> {
    const KINDS: [(&str, &str); 5] = [
        ("dependencies", "dependencies"),
        ("build-dependencies", "build-dependencies"),
        ("build_dependencies", "build-dependencies"),
        ("dev-dependencies", "dev-dependencies"),
        ("dev_dependencies", "dev-dependencies"),
    ];
    fn add(prefix: &str, table: &toml::Table, found: &mut Vec<String>) {
        for (key, kind) in KINDS {
            let Some(deps) = table.get(key) else { continue };
            for (name, value) in deps.as_table().unwrap() {
                let package = value
                    .get("package")
                    .and_then(toml::Value::as_str)
                    .unwrap_or(name);
                found.push(format!("{prefix}{kind}: {package}"));
            }
        }
    }
    let manifest: toml::Table = text.parse().unwrap();
    let mut found = Vec::new();
    add("", &manifest, &mut found);
    if let Some(targets) = manifest.get("target") {
        for (cfg, target) in targets.as_table().unwrap() {
            add(
                &format!("target.{cfg}."),
                target.as_table().unwrap(),
                &mut found,
            );
        }
    }
    found.sort();
    found.dedup();
    found
}

/// The names of the packages of each direct dependency of the manifest
/// `text`, of each table.
fn direct_dependencies(text: &str) -> Vec<String> {
    let mut names: Vec<String> = dependency_tables(text)
        .into_iter()
        .map(|entry| entry.rsplit(": ").next().unwrap_or_default().to_owned())
        .collect();
    names.sort();
    names.dedup();
    names
}

#[test]
fn the_direct_dependencies_are_the_known_ones() {
    let manifest = std::fs::read_to_string(root().join("Cargo.toml")).unwrap();
    assert_eq!(
        dependency_tables(&manifest),
        DEPENDENCIES,
        "a new direct dependency, or one in another table, can bring a macro \
         that makes unchecked code or a library of Google (#647): check it, \
         then change DEPENDENCIES"
    );
    // The check finds the barcode plugin in the table of each target
    // (#647), also when it stays in the table of iOS too.
    let everywhere =
        format!("{manifest}\n[dependencies.tauri-plugin-barcode-scanner]\nversion = \"~2.5.3\"\n");
    let found = dependency_tables(&everywhere);
    assert!(found.contains(&"dependencies: tauri-plugin-barcode-scanner".to_owned()));
    assert_ne!(found, DEPENDENCIES);
}

/// Each problem of the manifest `text` of a local plugin: no forbid lint
/// for unchecked code, a macro crate (its macros could bring code into the
/// phone crate), or a direct dependency that is not in
/// [`PLUGIN_DEPENDENCIES`].
fn plugin_problems(text: &str) -> Vec<String> {
    let manifest: toml::Table = text.parse().unwrap();
    let lint = manifest
        .get("lints")
        .and_then(|lints| lints.get("rust"))
        .and_then(|rust| rust.get(word(&["un", "safe_code"]).as_str()))
        .and_then(toml::Value::as_str);
    let mut problems = Vec::new();
    if lint != Some("forbid") {
        problems.push(format!("the lint of unchecked code is {lint:?}"));
    }
    let lib = manifest.get("lib");
    for key in ["proc-macro", "proc_macro"] {
        if lib.and_then(|lib| lib.get(key)).is_some() {
            problems.push(format!("a macro crate ({key} in [lib])"));
        }
    }
    let names = direct_dependencies(text);
    if names != PLUGIN_DEPENDENCIES {
        problems.push(format!(
            "check a new dependency, then change PLUGIN_DEPENDENCIES: {names:?}"
        ));
    }
    problems
}

/// Each local plugin forbids unchecked code in its manifest and has only
/// the known direct dependencies.
#[test]
fn the_local_plugins_forbid_unchecked_code_and_have_known_dependencies() {
    let folders = plugin_folders();
    assert!(
        folders.len() >= 2,
        "mobile/plugins/ holds the insets plugin and the scan plugin"
    );
    for folder in folders {
        let text = std::fs::read_to_string(folder.join("Cargo.toml")).unwrap();
        let found = plugin_problems(&text);
        assert!(found.is_empty(), "{}: {found:?}", folder.display());
        // The check finds a changed copy.
        let k = word(&["un", "safe_code"]);
        let weak = text.replace(&format!("{k} = \"forbid\""), &format!("{k} = \"warn\""));
        assert_ne!(weak, text);
        assert!(!plugin_problems(&weak).is_empty());
        let more = format!("{text}\n[target.x.dependencies]\nonce_cell = \"1\"\n");
        assert!(!plugin_problems(&more).is_empty());
        for key in ["proc-macro", "proc_macro"] {
            let macros = format!("{text}\n[lib]\n{key} = true\n");
            assert!(!plugin_problems(&macros).is_empty(), "{key}");
        }
    }
}

/// Verify round 2 of PR #643, P3-1: each way to write a dependency counts.
#[test]
fn the_dependency_check_reads_each_form() {
    let forms = [
        "[target.'cfg(target_os = \"ios\")'.dependencies.once_cell]\nversion = \"1\"\n",
        "[dependencies]\n\"once_cell\" = \"1\"\n",
        "[build-dependencies]\n  once_cell = \"1\"\n",
        "[dev-dependencies]\nother = { package = \"once_cell\", version = \"1\" }\n",
        "[target.x.dev_dependencies]\nonce_cell = \"1\"\n",
        "[dependencies.once_cell]\nversion = \"1\"\n",
    ];
    for form in forms {
        let names = direct_dependencies(&format!("[package]\nname = \"p\"\n{form}"));
        assert!(names.contains(&"once_cell".to_owned()), "{form}: {names:?}");
    }
}

/// The files of the crate with `text` added at the end of `file` (a new
/// file when it is not there).
fn with(file: &str, text: &str) -> Vec<(String, String)> {
    let mut files = rust_files();
    match files.iter_mut().find(|(name, _)| name == file) {
        Some((_, old)) => old.push_str(text),
        None => files.push((file.to_owned(), text.to_owned())),
    }
    files
}

#[test]
fn the_check_finds_each_way_in() {
    let k = keyword();
    let b = binding_macro();
    let e = entry_macro();
    let inc = word(&["inc", "lude"]);
    let p = word(&["pa", "th"]);
    let swift = word(&["swift", "_rs"]);
    let cases: Vec<(&str, Vec<(String, String)>)> = vec![
        (
            "the keyword in a comment",
            with("src/screen.rs", &format!("// an {k} note\n")),
        ),
        (
            "the keyword in a build script",
            with("build.rs", &format!("// {k}\n")),
        ),
        (
            "a block in a test",
            with("tests/phone.rs", &format!("fn _x() {{ {k} {{}} }}\n")),
        ),
        (
            "the binding macro in another file",
            with("src/app.rs", &format!("tauri::{b}!(other);\n")),
        ),
        (
            "a second entry point",
            with("src/lib.rs", &format!("#[tauri::{e}]\nfn other() {{}}\n")),
        ),
        (
            "the keyword in a local plugin",
            with(
                "../plugins/insets/src/lib.rs",
                &format!("fn _x() {{ {k} {{}} }}\n"),
            ),
        ),
        (
            "the keyword in the scan plugin",
            with(
                "../plugins/scan/build.rs",
                &format!("fn _x() {{ {k} {{}} }}\n"),
            ),
        ),
        (
            "the binding macro in a local plugin",
            with(
                "../plugins/insets/src/lib.rs",
                &format!("tauri::{b}!(init_plugin_other);\n"),
            ),
        ),
        (
            "a file in a new folder",
            with("sneak/x.rs", &format!("tauri::{b}!(init_plugin_other);\n")),
        ),
        (
            "a path module to a new folder",
            with(
                "src/camera.rs",
                &format!("#[{p} = \"../sneak/x.rs\"]\nmod sneak;\n"),
            ),
        ),
        (
            "a path in cfg_attr",
            with(
                "src/camera.rs",
                &format!("#[cfg_attr(ios, {p}= \"x.rs\")]\nmod sneak;\n"),
            ),
        ),
        (
            "the inner macro of the binding",
            with(
                "src/camera.rs",
                &format!(
                    "tauri::{swift}::{}!(fn init_plugin_other() -> *const ());\n",
                    word(&["sw", "ift"])
                ),
            ),
        ),
        (
            "the inner macro with no path",
            with(
                "src/camera.rs",
                &format!(
                    "{} !(fn f() -> u8);
",
                    word(&["sw", "ift"])
                ),
            ),
        ),
        (
            "the inner macro of the entry point",
            with(
                "src/app.rs",
                &format!("tauri::{}!();\n", word(&["android", "_binding"])),
            ),
        ),
        (
            "an include with spaces",
            with(
                "src/lib.rs",
                &format!("mod again {{ {inc}!( \"ios_binding.rs\" ); }}\n"),
            ),
        ),
        (
            "an include with concat",
            with(
                "src/lib.rs",
                &format!("mod again {{ {inc}!(concat!(\"ios_\", \"binding.rs\")); }}\n"),
            ),
        ),
        (
            "an include of a file in a new folder",
            with(
                "src/lib.rs",
                &format!("mod generated {{ {inc}!(\"../sneak/y.rs\"); }}\n"),
            ),
        ),
        (
            "an include from the build folder",
            with(
                "src/lib.rs",
                &format!("{inc}!(concat!(env!(\"OUT_DIR\"), \"/x.rs\"));\n"),
            ),
        ),
        (
            "code from the build folder next to the text of the notices",
            with(
                "src/licences.rs",
                &format!("{inc}!(concat!(env!(\"OUT_DIR\"), \"/x.rs\"));\n"),
            ),
        ),
        (
            "an include under another name",
            with("src/lib.rs", &format!("use std::{inc} as i;\n")),
        ),
        (
            "an allowed include in another file",
            with("src/ui.rs", &format!("{inc}!(\"command_list.rs\");\n")),
        ),
        (
            "a text include",
            with(
                "src/ui.rs",
                &format!("const X: &str = {inc}_str!(\"x.txt\");\n"),
            ),
        ),
    ];
    assert!(problems(&rust_files()).is_empty());
    for (case, files) in cases {
        assert!(
            !problems(&files).is_empty(),
            "the check did not find: {case}"
        );
    }
    // The binding file: other code, and no decision in its comment.
    let mut files = rust_files();
    let binding = files
        .iter_mut()
        .find(|(name, _)| name == BINDING_FILE)
        .unwrap();
    binding.1.push_str("pub fn extra() {}\n");
    assert!(
        !problems(&files).is_empty(),
        "other code in the binding file"
    );
    let mut files = rust_files();
    let binding = files
        .iter_mut()
        .find(|(name, _)| name == BINDING_FILE)
        .unwrap();
    binding.1 = binding.1.replace("30 December 2026", "30 Dec");
    assert!(!problems(&files).is_empty(), "no decision in the comment");
    // The entry point moved off `run`.
    let mut files = rust_files();
    let app = files
        .iter_mut()
        .find(|(name, _)| name == ENTRY_FILE)
        .unwrap();
    app.1 = app.1.replace("pub fn run()", "pub fn run_it()");
    assert!(!problems(&files).is_empty(), "the entry point off run");
}

#[test]
fn the_word_check_finds_a_whole_word_only() {
    let word = keyword();
    assert!(has_word(&format!("{word} fn x()"), &word));
    assert!(has_word(&format!("a `{word}` block"), &word));
    assert!(!has_word(&format!("not_{word}_here"), &word));
    assert!(!has_word(&format!("{word}ty"), &word));
}

/// Each table of the manifest `text` that names the dependency `name`, with
/// its entry: `""` for a table that is not a target table.
fn tables_of<'a>(manifest: &'a toml::Table, name: &str) -> Vec<(String, &'a toml::Value)> {
    const KINDS: [&str; 5] = [
        "dependencies",
        "build-dependencies",
        "build_dependencies",
        "dev-dependencies",
        "dev_dependencies",
    ];
    let mut found = Vec::new();
    for kind in KINDS {
        if let Some(entry) = manifest.get(kind).and_then(|table| table.get(name)) {
            found.push((String::new(), entry));
        }
    }
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        for (target, tables) in targets {
            for kind in KINDS {
                if let Some(entry) = tables.get(kind).and_then(|table| table.get(name)) {
                    found.push((target.clone(), entry));
                }
            }
        }
    }
    found
}

/// Each dependency of [`FIXED_FEATURES`] has no default features and only
/// its features, in each table ([`DEPENDENCIES`] checks the tables).
#[test]
fn each_dependency_with_fixed_features_has_only_them() {
    let manifest: toml::Table = std::fs::read_to_string(root().join("Cargo.toml"))
        .unwrap()
        .parse()
        .unwrap();
    for (name, features, reason) in FIXED_FEATURES {
        let found = tables_of(&manifest, name);
        assert!(!found.is_empty(), "{name} ({reason}): in no table");
        for (table, entry) in &found {
            assert_eq!(
                entry.get("default-features").and_then(toml::Value::as_bool),
                Some(false),
                "{name} ({reason}) in {table:?}: no default features"
            );
            let mut got: Vec<&str> = entry
                .get("features")
                .and_then(toml::Value::as_array)
                .map(|list| list.iter().filter_map(toml::Value::as_str).collect())
                .unwrap_or_default();
            got.sort_unstable();
            assert_eq!(
                got, *features,
                "{name} ({reason}) in {table:?}: its features"
            );
        }
    }
}
