//! Unit tests of the readers and writers of the module. The tests of the
//! whole format, with the catalog and the create path, are in
//! `tests/template_file.rs`.

use std::path::Path;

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
fn the_export_writes_a_path_in_the_repository_as_relative() {
    let repo = std::env::temp_dir().join("repo");
    let repo_text = repo.to_string_lossy().into_owned();
    assert_eq!(schema::exported_repo_path(&repo_text, &repo), ".");
    assert_eq!(
        schema::exported_repo_path(&repo_text, &repo.join("a")),
        ".."
    );
    assert_eq!(
        schema::exported_repo_path(&repo_text, &repo.join("a").join("b")),
        "../.."
    );
    let other = std::env::temp_dir().join("other");
    assert_eq!(schema::exported_repo_path(&repo_text, &other), repo_text);
    assert_eq!(schema::exported_repo_path("", &other), "");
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
