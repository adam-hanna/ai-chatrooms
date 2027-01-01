//! Unit tests of the readers and writers of the module. The tests of the
//! whole format, with the catalog and the create path, are in
//! `tests/template_file.rs`.

use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path, Prefix};

use serde_json::Value;
use ts_rs::{Config, TS, TypeVisitor};

use super::node::Node;
use super::*;

fn folder() -> &'static Path {
    Path::new("/work/templates")
}

#[test]
fn yaml_refuses_an_anchor_an_alias_and_a_tag() {
    for text in [
        "name: &a room\nbrief: x\n",
        "a: &x [1]\nb: *x\n",
        "name: !!str room\n",
        "name: room\n---\nname: other\n",
    ] {
        let error = yaml::read(text).map(|_| ()).unwrap_err();
        assert!(
            matches!(error, FileError::Form { .. }),
            "{text:?}: {error:?}"
        );
        assert!(
            !error.to_string().contains("room"),
            "the error quotes the file: {error}"
        );
    }
}

#[test]
fn yaml_reads_the_core_schema() {
    let (node, lines) = yaml::read(
        "a: null\nb: ~\nc: true\nd: 12\ne: -3\nf: 0x1F\ng: 1.5\nh: '12'\ni: none\nj: |\n  two\n  lines\n",
    )
    .unwrap();
    let value = node.to_value();
    assert_eq!(value["a"], serde_json::Value::Null);
    assert_eq!(value["b"], serde_json::Value::Null);
    assert_eq!(value["c"], true);
    assert_eq!(value["d"], 12);
    assert_eq!(value["e"], -3);
    assert_eq!(value["f"], 31);
    assert_eq!(value["g"], 1.5);
    assert_eq!(value["h"], "12");
    assert_eq!(value["i"], "none");
    assert_eq!(value["j"], "two\nlines\n");
    assert_eq!(lines["d"], Position { line: 4, column: 1 });
}

#[test]
fn yaml_refuses_a_key_that_occurs_two_times() {
    let error = yaml::read("a: 1\na: 2\n").map(|_| ()).unwrap_err();
    assert_eq!(
        error,
        FileError::Form {
            position: Some(Position { line: 2, column: 1 }),
            reason: node::DUPLICATE_KEY.to_owned(),
        }
    );
}

#[test]
fn yaml_refuses_a_deep_file() {
    let mut text = String::new();
    for depth in 0..40 {
        text.push_str(&" ".repeat(depth * 2));
        text.push_str("a:\n");
    }
    assert!(yaml::read(&text).is_err());
}

#[test]
fn the_yaml_writer_keeps_each_text() {
    let texts = [
        "",
        "plain",
        "two\nlines",
        "two\nlines\n",
        "ends in two\n\n",
        "\nstarts with a line feed",
        "  starts with spaces\nand more",
        "a tab\there",
        "quote \" and \\ back",
        "yes",
        "null",
        "12",
        "- dash",
        "key: value",
        "# hash",
        "trailing space ",
        "only\n   \nspaces line",
        "control \u{7} bell",
        "emoji \u{1F600} and \u{2028} separator",
        "\r\n windows",
    ];
    for text in texts {
        let node = Node::Object(vec![
            ("text".to_owned(), Node::String(text.to_owned())),
            (
                "list".to_owned(),
                Node::Array(vec![Node::Object(vec![(
                    "inner".to_owned(),
                    Node::String(text.to_owned()),
                )])]),
            ),
        ]);
        let written = yaml::write(&node, "comment");
        let (read, _) = yaml::read(&written)
            .unwrap_or_else(|error| panic!("{text:?} does not read back: {error}\n{written}"));
        assert_eq!(read, node, "{text:?}\n{written}");
    }
}

#[test]
fn json_refuses_a_key_that_occurs_two_times() {
    let error = read(
        b"{\"name\": \"a\", \"name\": \"b\"}",
        Format::Json,
        folder(),
    )
    .unwrap_err();
    assert!(matches!(error, FileError::Form { .. }), "{error:?}");
}

#[test]
fn toml_gives_the_line_of_a_key() {
    let (_, lines) =
        toml_format::read("name = \"a\"\n\n[[agents]]\nname = \"b\"\nrole = \"c\"\n").unwrap();
    assert_eq!(lines["name"].line, 1);
    assert_eq!(lines["agents[0].name"].line, 4);
    assert_eq!(lines["agents[0].role"].line, 5);
}

#[test]
fn a_toml_date_is_refused() {
    let error = read(b"brief = 2026-12-31\n", Format::Toml, folder()).unwrap_err();
    assert!(error.to_string().contains("date"), "{error}");
}

#[test]
fn the_pattern_of_a_path_has_no_index() {
    assert_eq!(schema::pattern("agents[12].name"), "agents[].name");
    assert_eq!(
        schema::pattern("moderator.settings.model"),
        "moderator.settings.model"
    );
}

#[test]
fn a_relative_path_is_relative_to_the_folder_of_the_file() {
    assert_eq!(
        schema::lexical_join(Path::new("/work/repo/templates"), ".."),
        Path::new("/work/repo")
    );
    assert_eq!(
        schema::lexical_join(Path::new("/work/templates"), "./../repo/./x"),
        Path::new("/work/repo/x")
    );
}

#[test]
fn the_export_writes_a_path_in_the_repository_as_relative_and_no_other_path() {
    let repo = std::env::temp_dir().join("repo");
    let repo_text = repo.to_string_lossy().into_owned();
    let some = |text: &str| Some(text.to_owned());
    assert_eq!(schema::exported_repo_path(&repo_text, &repo), some("."));
    assert_eq!(
        schema::exported_repo_path(&repo_text, &repo.join("a")),
        some("..")
    );
    assert_eq!(
        schema::exported_repo_path(&repo_text, &repo.join("a").join("b")),
        some("../..")
    );
    let other = std::env::temp_dir().join("other");
    assert_eq!(schema::exported_repo_path(&repo_text, &other), None);
    assert_eq!(schema::exported_repo_path("", &other), some(""));
}

/// A repository under a folder with a device name: the export writes no
/// `repoPath`, so that the file imports again in each encoding (the import
/// refuses the joined path of `".."` there).
#[test]
fn the_export_of_a_repository_under_a_device_name_has_no_path_and_imports_again() {
    let base = missing_folder();
    for part in ["aux", "con.d"] {
        let repo = base.join(part).join("repo");
        let folder = repo.join("templates");
        let mut spec = read(
            br#"{"name": "r", "agents": [{"name": "a", "provider": "p"}]}"#,
            Format::Json,
            &folder,
        )
        .unwrap()
        .room;
        spec.repo_path = repo.to_string_lossy().into_owned();
        assert_eq!(schema::exported_repo_path(&spec.repo_path, &folder), None);
        assert!(read_repo_path("..", &folder).is_err(), "{part}");
        for format in Format::ALL {
            let text = write("t", &spec, *format, &folder).unwrap();
            assert!(!text.contains("repoPath"), "{format:?}\n{text}");
            let file = read(text.as_bytes(), *format, &folder).unwrap();
            assert_eq!(file.given.get("repoPath"), None, "{format:?}");
            assert_eq!(file.room.repo_path, "", "{format:?}");
        }
    }
    assert!(!base.exists());
}

#[test]
fn an_unknown_key_in_an_error_is_cut_and_escaped() {
    let long = "k".repeat(200);
    let text = format!("{{\"{long}\": 1}}");
    let error = read(text.as_bytes(), Format::Json, folder()).unwrap_err();
    let shown = error.to_string();
    assert!(shown.contains(&"k".repeat(64)), "{shown}");
    assert!(!shown.contains(&"k".repeat(65)), "{shown}");
    let error = read(b"{\"a\\u0007b\": 1}", Format::Json, folder()).unwrap_err();
    assert!(error.to_string().contains("a\\u{7}b"), "{error}");
}

#[test]
fn the_extension_selects_the_format() {
    assert_eq!(Format::of_path(Path::new("a.JSON")), Ok(Format::Json));
    assert_eq!(Format::of_path(Path::new("a.toml")), Ok(Format::Toml));
    assert_eq!(Format::of_path(Path::new("a.yml")), Ok(Format::Yaml));
    assert_eq!(Format::of_path(Path::new("a.yaml")), Ok(Format::Yaml));
    assert_eq!(
        Format::of_path(Path::new("a.txt")),
        Err(FileError::UnknownExtension)
    );
    assert_eq!(
        Format::of_path(Path::new("a")),
        Err(FileError::UnknownExtension)
    );
}

#[test]
fn the_suggested_name_is_a_slug() {
    assert_eq!(suggested_file_name("Billing team"), "billing-team.toml");
    assert_eq!(suggested_file_name("???"), "template.toml");
}

/// Path texts of each system (section 7.1). The rule reads the text only, so
/// each case runs on each system.
#[test]
fn a_network_path_and_a_device_path_are_refused_on_each_system() {
    for text in [
        r"\\server\share\repo",
        "//server/share/repo",
        r"\/server/share",
        r"/\server\share",
        r"\\?\C:\repo",
        r"\\?\UNC\server\share",
        r"\\.\pipe\name",
        r"\\.\C:\repo",
        r"\\server@SSL\share",
        "//?/C:/repo",
        r"\??\C:\repo",
        r"\??\UNC\server\share",
        "/??/C:/repo",
        "C:repo",
        "c:",
        r"C:\repos\NUL",
        r"C:\repos\con.txt",
        "/home/me/aux",
        "repos/COM1/x",
        "LPT\u{b9}",
        "nul ",
        "CONOUT$",
    ] {
        assert!(
            schema::is_network_or_device(text),
            "{text:?} is not refused"
        );
    }
    for text in [
        r"C:\repos\billing",
        "C:/repos/billing",
        "/Users/me/repos/billing",
        "..",
        "../repo",
        r"..\repo",
        "repo",
        "/consoles/control",
        "/home/me/auxiliary",
        "/srv/com10",
        r"\repo",
        "/repo",
    ] {
        assert!(!schema::is_network_or_device(text), "{text:?} is refused");
    }
}

/// On Windows, `std::path` gives a prefix other than a drive letter only for
/// a text that the rule refuses. On another system `std::path` gives no
/// prefix, so the loop checks nothing there.
#[test]
fn each_prefix_of_std_path_but_a_drive_letter_is_refused() {
    for text in [
        r"\\server\share",
        r"\\?\C:\x",
        r"\\?\UNC\server\share",
        r"\\?\pictures",
        r"\\.\COM1",
        "//server/share",
        r"C:\x",
        "C:x",
    ] {
        if let Some(Component::Prefix(prefix)) = Path::new(text).components().next()
            && !matches!(prefix.kind(), Prefix::Disk(_))
        {
            assert!(schema::is_network_or_device(text), "{text:?}");
        }
    }
}

#[test]
fn a_file_with_a_network_path_is_refused() {
    let error = read(
        br#"{"repoPath": "\\\\server\\share"}"#,
        Format::Json,
        folder(),
    )
    .unwrap_err();
    assert!(
        matches!(&error, FileError::Field { field, .. } if field == "repoPath"),
        "{error:?}"
    );
    assert!(!error.to_string().contains("server"), "{error}");
}

/// A folder that does not exist: the read of a path under it proves that
/// the read opens no file and no folder for `repoPath` (section 7.1).
fn missing_folder() -> std::path::PathBuf {
    let base = std::env::temp_dir().join("tplfile-no-such-folder-5c1e0f");
    assert!(!base.exists(), "{base:?} exists");
    base
}

fn read_repo_path(path: &str, folder: &Path) -> Result<ReadFile, FileError> {
    let text = serde_json::json!({ "repoPath": path }).to_string();
    read(text.as_bytes(), Format::Json, folder)
}

/// A device name gets its own text, in the text of the file and in the
/// joined path: `"."` from a folder `aux` is refused as `"../aux"` is.
#[test]
fn a_device_name_is_refused_with_its_own_text_also_in_the_joined_path() {
    let base = missing_folder();
    let in_aux = base.join("aux").join("templates");
    let work = base.join("work");
    let absolute = base
        .join("aux.git")
        .join("repo")
        .to_string_lossy()
        .into_owned();
    for (path, folder) in [
        (".", base.join("aux")),
        ("..", in_aux.clone()),
        ("repo", in_aux),
        ("../aux", work.clone()),
        ("../Con.d/repo", work.clone()),
        (absolute.as_str(), work),
    ] {
        let error = read_repo_path(path, &folder).unwrap_err();
        assert!(
            matches!(&error, FileError::Field { field, reason, .. }
                if field == "repoPath" && reason == schema::DEVICE_NAME_REFUSAL),
            "{path:?} in {folder:?}: {error:?}"
        );
        let shown = error.to_string();
        assert!(shown.contains("Windows device"), "{shown}");
        assert!(shown.contains("Rename the folder"), "{shown}");
        assert!(!shown.contains("repo\""), "{shown}");
    }
    assert!(!base.exists());
    let error = read(
        br#"{"repoPath": "\\\\server\\share"}"#,
        Format::Json,
        folder(),
    )
    .unwrap_err();
    assert!(!error.to_string().contains("Windows device"), "{error}");
}

/// A drive after the first part: on Windows the join gives a path relative
/// to that drive, which the import refuses with its own text. On another
/// system the joined path starts with a separator, and a `:` in a folder
/// name stays valid. The rule reads the text only.
#[test]
fn a_drive_after_the_first_part_is_refused_by_the_joined_text() {
    for text in ["X:", "X:y", "c:repo", r"X:y\z"] {
        assert!(schema::is_drive_relative(text), "{text:?}");
    }
    for text in [
        r"C:\repo",
        "C:/repo",
        "/work/X:y",
        "/work/a:b",
        "repo",
        "",
        "1:x",
        ":x",
    ] {
        assert!(!schema::is_drive_relative(text), "{text:?}");
    }
    let base = missing_folder();
    let work = base.join("work");
    for path in ["a/X:y", r"a\X:\b", "a/b:c"] {
        let joined = schema::lexical_join(&work, path);
        let drive = schema::is_drive_relative(&joined.to_string_lossy());
        match read_repo_path(path, &work) {
            Err(FileError::Field { field, reason, .. }) => {
                assert_eq!(field, "repoPath");
                assert!(drive, "{path:?} is refused: {reason}");
                assert_eq!(reason, schema::DRIVE_PART_REFUSAL, "{path:?}");
            }
            Ok(file) => {
                assert!(!drive, "{path:?} is accepted as {:?}", file.room.repo_path);
                assert_eq!(file.room.repo_path, joined.to_string_lossy(), "{path:?}");
            }
            Err(other) => panic!("{path:?}: {other:?}"),
        }
    }
    // A `:` in a folder name of an absolute POSIX path is valid where the
    // system takes such a path as absolute.
    let absolute = base.join("a:b").join("repo");
    if absolute.is_absolute() && !cfg!(windows) {
        let file = read_repo_path(&absolute.to_string_lossy(), &work).unwrap();
        assert_eq!(file.room.repo_path, absolute.to_string_lossy());
    }
    assert!(!base.exists());
}

/// An absolute path loses its `.` and `..` parts by their text, as a
/// relative path does, with no file system call.
#[test]
fn an_absolute_path_is_normalized_by_its_text() {
    let base = missing_folder();
    let work = base.join("work");
    let given = base.join("a").join("..").join(".").join("b");
    let file = read_repo_path(&given.to_string_lossy(), &work).unwrap();
    let expected = base.join("b").to_string_lossy().into_owned();
    assert_eq!(file.room.repo_path, expected);
    assert_eq!(file.given["repoPath"], Value::String(expected));
    assert!(file.repo_path_outside);
    let file = read_repo_path(&work.join("x").join("..").to_string_lossy(), &work).unwrap();
    assert_eq!(file.room.repo_path, work.to_string_lossy());
    assert!(!file.repo_path_outside);
    assert!(!base.exists());
}

#[test]
fn the_read_tells_when_the_path_is_outside_the_folder_of_the_file() {
    let base = std::env::temp_dir().join("work");
    let folder = base.join("repo").join("templates");
    let outside = |path: &str| {
        let text = serde_json::json!({ "repoPath": path }).to_string();
        read(text.as_bytes(), Format::Json, &folder)
            .unwrap()
            .repo_path_outside
    };
    assert!(!outside("."));
    assert!(!outside("./sub"));
    assert!(outside(".."));
    assert!(outside("../../other"));
    assert!(!outside(&folder.join("x").to_string_lossy()));
    assert!(outside(&base.to_string_lossy()));
}

/// Each path of the schema, with the highest index, is short enough to have
/// its positions (`MAX_PARENT_PATH_BYTES`).
#[test]
fn each_path_of_the_schema_has_its_positions() {
    let index = crate::hub::validate::MAX_AGENTS - 1;
    for leaf in schema::leaves() {
        let path = leaf.replace("[]", &format!("[{index}]"));
        assert!(
            recorded_parent(&path).is_some(),
            "{path} is longer than MAX_PARENT_PATH_BYTES"
        );
    }
}

#[test]
fn an_expected_text_in_a_value_is_not_shown() {
    for text in [
        r#"{"agents": [{"name": "a", "effort": "x expected SECRET-1"}]}"#,
        r#"{"agents": [{"name": "a", "permissionPreset": "x expected SECRET-1"}]}"#,
        r#"{"settings": {"depthCap": "x expected SECRET-1"}}"#,
    ] {
        let error = read(text.as_bytes(), Format::Json, folder()).unwrap_err();
        assert!(!error.to_string().contains("SECRET"), "{error}");
    }
}

#[test]
fn a_toml_date_or_infinite_number_names_the_field_cut_and_escaped() {
    let key = format!("k\u{1b}{}", "k".repeat(300));
    for value in ["2026-12-31", "inf"] {
        let text = format!("[\"{}\"]\nx = {value}\n", key.replace('\u{1b}', "\\u001b"));
        let error = toml_format::read(&text).map(|_| ()).unwrap_err();
        let shown = error.to_string();
        assert!(!shown.contains('\u{1b}'), "{shown:?}");
        assert!(!shown.contains(&"k".repeat(65)), "{shown:?}");
    }
}

/// Section 4: CRLF line ends read as LF, in each encoding.
#[test]
fn a_file_with_crlf_line_ends_reads_as_the_same_text_with_lf() {
    let files = [
        (
            Format::Json,
            "{\r\n  \"brief\": \"one\\ntwo\\n\"\r\n}\r\n".to_owned(),
        ),
        (
            Format::Toml,
            "brief = \"\"\"\r\none\r\ntwo\r\n\"\"\"\r\n".to_owned(),
        ),
        (
            Format::Toml,
            "brief = \'\'\'\r\none\r\ntwo\r\n\'\'\'\r\n".to_owned(),
        ),
        (Format::Yaml, "brief: |\r\n  one\r\n  two\r\n".to_owned()),
    ];
    for (format, text) in files {
        let file = read(text.as_bytes(), format, folder()).unwrap();
        assert_eq!(file.given["brief"], "one\ntwo\n", "{format:?}: {text:?}");
        let lf = text.replace("\r\n", "\n");
        assert_eq!(read(lf.as_bytes(), format, folder()).unwrap(), file);
    }
}

/// A text with CR or CRLF that the app writes reads back the same in each
/// encoding: the writers escape a CR, so the change of CRLF does not touch
/// it.
#[test]
fn a_written_cr_reads_back_in_each_encoding() {
    let mut spec = read(
        br#"{"name": "r", "agents": [{"name": "a", "provider": "p"}]}"#,
        Format::Json,
        folder(),
    )
    .unwrap()
    .room;
    spec.brief = "one\r\ntwo\rthree\n".to_owned();
    for format in Format::ALL {
        let text = write("t", &spec, *format, folder()).unwrap();
        let file = read(text.as_bytes(), *format, folder()).unwrap();
        assert_eq!(file.room.brief, spec.brief, "{format:?}\n{text}");
    }
}

#[test]
fn an_empty_yaml_text_field_is_absent() {
    let file = read(b"brief:\nname: ~\n", Format::Yaml, folder()).unwrap();
    assert_eq!(file.given, serde_json::json!({}));
    let file = read(br#"{"brief": null}"#, Format::Json, folder()).unwrap();
    assert_eq!(file.given, serde_json::json!({}));
}

// The completeness of the schema (section 13, test 1): the keys of each
// table of the skeleton against the fields of its type. The JSON of the
// skeleton does not show a field with `skip_serializing_if`, the fields in
// an `Option` of a table with `None`, or the keys of a map; the TypeScript
// declaration of `ts-rs` names each field.

/// The fields of a TypeScript declaration `type X = { a: T, b?: U, };`: the
/// name and the type text of each.
fn ts_fields(decl: &str) -> Vec<(String, String)> {
    let mut text = String::new();
    let mut rest = decl;
    while let Some(start) = rest.find("/*") {
        text.push_str(&rest[..start]);
        rest = rest[start..]
            .find("*/")
            .map_or("", |end| &rest[start + end + 2..]);
    }
    text.push_str(rest);
    let body = &text[text.find('{').unwrap() + 1..text.rfind('}').unwrap()];
    let mut fields = Vec::new();
    let mut depth = 0_i32;
    let mut piece = String::new();
    for c in body.chars().chain([',']) {
        match c {
            '{' | '<' | '(' | '[' => depth += 1,
            '}' | '>' | ')' | ']' => depth -= 1,
            _ => {}
        }
        if c == ',' && depth == 0 {
            if let Some((name, kind)) = piece.split_once(':') {
                let name = name.trim().trim_end_matches('?').trim_matches('"');
                fields.push((name.to_owned(), kind.trim().to_owned()));
            }
            piece.clear();
        } else {
            piece.push(c);
        }
    }
    fields
}

/// The declaration of each exported type that `T` names.
struct Declarations(HashMap<String, String>);

impl TypeVisitor for Declarations {
    fn visit<T: TS + 'static + ?Sized>(&mut self) {
        if T::output_path().is_some() {
            let config = Config::new();
            self.0.insert(T::ident(&config), T::decl(&config));
        }
    }
}

/// One table of the schema: its pattern, its type name, its fields and the
/// declarations of the types that it names.
struct Table {
    pattern: &'static str,
    name: String,
    fields: Vec<(String, String)>,
    declarations: HashMap<String, String>,
}

fn table<T: TS + 'static>(pattern: &'static str) -> Table {
    let config = Config::new();
    let mut declarations = Declarations(HashMap::new());
    T::visit_dependencies(&mut declarations);
    Table {
        pattern,
        name: T::ident(&config),
        fields: ts_fields(&T::decl(&config)),
        declarations: declarations.0,
    }
}

/// The tables of the schema. A new table type (a field that holds a struct)
/// goes here, with a value in the skeleton (`schema::shape`).
fn tables() -> Vec<Table> {
    use crate::model::{ModeratorSettings, NewAgent, NewModerator, NewRoom, RoomSettings};
    vec![
        table::<NewRoom>(""),
        table::<RoomSettings>("settings"),
        table::<NewAgent>("agents[]"),
        table::<NewModerator>("moderator"),
        table::<ModeratorSettings>("moderator.settings"),
    ]
}

/// The identifiers in a TypeScript type text.
fn identifiers(kind: &str) -> Vec<&str> {
    kind.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|word| !word.is_empty())
        .collect()
}

/// The right side of a declaration `type X = ...;`.
fn declared(decl: &str) -> &str {
    decl.split_once('=').map_or(decl, |(_, right)| right).trim()
}

#[test]
fn each_table_of_the_skeleton_has_each_field_of_its_type() {
    let shape = schema::shape();
    let tables = tables();
    for table in &tables {
        let path = table.pattern.replace("[]", "[0]");
        let at = if path.is_empty() {
            Some(&shape)
        } else {
            schema::value_at(&shape, &path)
        };
        let keys: BTreeSet<&str> = at
            .and_then(Value::as_object)
            .map(|map| map.keys().map(String::as_str).collect())
            .unwrap_or_default();
        for (field, kind) in &table.fields {
            let field_path = child_path(table.pattern, field);
            assert!(
                keys.contains(field.as_str()),
                "the field `{field_path}` of `{}` is not in the JSON of the skeleton \
                 (`schema::shape`): a field with `skip_serializing_if` needs a value in the \
                 skeleton that it writes, or the file layer does not know it \
                 (docs/design-template-files.md, section 3.1)",
                table.name
            );
            assert!(
                !kind.contains("Record<") && !kind.contains("[key"),
                "the field `{field_path}` of `{}` is a map: a template file has no rule for the \
                 keys of a map; give it a struct with named fields \
                 (docs/design-template-files.md, section 3.1)",
                table.name
            );
            assert!(
                !kind.contains('{'),
                "the field `{field_path}` of `{}` has an inline object type (`ts(inline)` or \
                 `ts(type = ...)`): the table check sees only a named table \
                 type, so the fields of that object are not checked; give the field a named \
                 struct type and add it to `tables` (docs/design-template-files.md, section 3.1)",
                table.name
            );
            for word in identifiers(kind) {
                let Some(decl) = table.declarations.get(word) else {
                    continue;
                };
                if !declared(decl).starts_with('{') {
                    continue;
                }
                let wanted = if kind.starts_with("Array<") {
                    format!("{field_path}[]")
                } else {
                    field_path.clone()
                };
                assert!(
                    tables
                        .iter()
                        .any(|other| other.pattern == wanted && other.name == word),
                    "the field `{field_path}` holds the table type `{word}`: add `{word}` at \
                     `{wanted}` to `tables` in template_file/tests.rs, and give it a value \
                     (`Some`) in the skeleton, so that each of its fields is a key of the file \
                     (docs/design-template-files.md, section 3.1)"
                );
            }
        }
        let fields: BTreeSet<&str> = table.fields.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            keys, fields,
            "the keys of `{}` in the skeleton differ from the fields of `{}`",
            table.pattern, table.name
        );
    }
}

/// AGENTS.md, "Rules the code must keep": each new setting of a room or of a
/// member goes into `NewRoom`. The settings of a running agent (`edit_member`)
/// are stored outside `NewRoom`, so a new one could miss the file.
#[test]
fn each_stored_setting_is_a_key_of_the_file() {
    use crate::model::{AgentSettings, NewAgent};
    let config = Config::new();
    let names = |decl: String| -> BTreeSet<String> {
        ts_fields(&decl).into_iter().map(|(name, _)| name).collect()
    };
    let file = names(NewAgent::decl(&config));
    for key in names(AgentSettings::decl(&config)) {
        assert!(
            file.contains(&key),
            "the stored setting `AgentSettings.{key}` is not a key of a template file: AGENTS.md, \
             \"Each new setting of a room or of a member goes into `NewRoom`\""
        );
    }
}

/// Section 3.3: `"none"` is "no value" only where the field takes no text.
/// No text value of an enum of the schema may be `none`: it would read as
/// "no value".
#[test]
fn no_enum_value_of_the_schema_is_none() {
    for table in tables() {
        for (field, kind) in &table.fields {
            for word in identifiers(kind) {
                let Some(decl) = table.declarations.get(word) else {
                    continue;
                };
                for value in declared(decl).trim_end_matches(';').split('|') {
                    assert_ne!(
                        value.trim(),
                        format!("\"{}\"", schema::NONE_TEXT),
                        "the type `{word}` of `{}` has the value \"none\": a file reads \
                         \"none\" there as no value (docs/design-template-files.md, section \
                         3.3, \"A value none\")",
                        child_path(table.pattern, field)
                    );
                }
            }
        }
    }
}
