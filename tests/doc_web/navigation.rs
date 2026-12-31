use super::doc;
use std::fs;

const GUIDE: &str = r#"module guide
pub fn identity(x: u64) -> u64 { let body_marker = x; body_marker } // <tag> & more
/// Private prose.
priv fn hidden_helper() -> u64 { 42 }
pub struct Zoom { level: u64, priv secret_field: u64 }
impl Zoom {
    pub fn read(self) -> u64 { self.level }
    priv fn secret_method(self) -> u64 { self.secret_field }
}
"#;

#[test]
fn follow_module_and_symbol_links_to_escaped_source_lines() {
    let (root, _) = doc(GUIDE, &[]);
    let read = |file: &str| fs::read_to_string(root.join("site").join(file)).unwrap();
    let index = read("index.html");
    assert!(index.contains(r#"href="module-guide.html""#));
    let module = read("module-guide.html");
    assert!(module.contains(r#"href="symbol-fn-guide-identity.html""#));
    assert!(module.contains(r#"href="symbol-struct-guide-~5aoom.html""#));
    let zoom = read("symbol-struct-guide-~5aoom.html");
    assert!(zoom.contains(r#"id="struct-guide-Zoom""#));

    let symbol = read("symbol-fn-guide-identity.html");
    assert!(symbol.contains(r#"id="fn-guide-identity""#));
    assert!(symbol.contains(r#"href="module-guide.html""#));
    assert!(symbol.contains(r#"href="source-guide.html#L2""#));
    let source = read("source-guide.html");
    assert!(source.contains(r#"href="module-guide.html""#));
    for (i, line) in GUIDE.lines().enumerate() {
        let number = i + 1;
        assert!(source.contains(&format!(r#"id="L{number}""#)));
        let escaped = line
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        assert!(source.contains(&escaped), "missing source line {number}");
    }
    assert!(!source.contains("<tag>"));
}

#[test]
fn public_only_preserves_line_targets_without_publishing_implementation_details() {
    let (root, _) = doc(GUIDE, &["--public-only"]);
    let site = root.join("site");
    let symbol = fs::read_to_string(site.join("symbol-fn-guide-identity.html")).unwrap();
    assert!(symbol.contains(r#"href="source-guide.html#L2""#));
    let source = fs::read_to_string(site.join("source-guide.html")).unwrap();
    assert!(source.contains(r#"id="L2""#));
    assert!(source.contains("fn identity("));
    assert!(!source.contains(r#"id="L4""#));

    for entry in fs::read_dir(site).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        let contents = fs::read_to_string(&path).unwrap();
        for secret in [
            "hidden_helper",
            "Private prose",
            "secret_field",
            "secret_method",
            "body_marker",
        ] {
            assert!(
                !name.contains(secret) && !contents.contains(secret),
                "{name} exposed {secret}"
            );
        }
    }
}

fn assert_rebuild_rejected(root: &std::path::Path, flags: &[&str]) -> String {
    let site = root.join("site");
    assert!(site.join("index.html").is_file());
    assert!(site.join("search.js").is_file());
    let original: Vec<_> = fs::read_dir(&site)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let contents = path.is_file().then(|| fs::read_to_string(&path).unwrap());
            (path, contents)
        })
        .collect();

    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(["doc", "main.ax", "-o", "site"]).args(flags);
    let (status, out, err) = super::process::run(command, root);
    assert_eq!(status.code(), Some(1), "{out}\n{err}");
    assert_eq!(fs::read_dir(&site).unwrap().count(), original.len());
    for (path, contents) in original {
        match contents {
            Some(text) => assert_eq!(fs::read_to_string(&path).unwrap(), text, "{path:?}"),
            None => assert!(path.is_dir(), "{path:?}"),
        }
    }
    err
}

#[test]
fn public_only_refuses_to_overwrite_a_private_reference() {
    let (root, _) = doc(GUIDE, &[]);
    assert!(
        root.join("site/symbol-fn-guide-hidden_helper.html")
            .is_file()
    );
    let err = assert_rebuild_rejected(&root, &["--public-only"]);
    assert!(err.contains("fresh"), "{err}");
}

#[test]
fn rebuild_preserves_an_authored_search_script() {
    let (root, _) = doc(GUIDE, &[]);
    fs::write(root.join("site/search.js"), "// Handwritten search\n").unwrap();
    assert_rebuild_rejected(&root, &[]);
}

#[test]
fn source_page_directory_collision_leaves_search_and_index_unchanged() {
    let (root, _) = doc(GUIDE, &[]);
    fs::write(
        root.join("main.ax"),
        GUIDE.replace("module guide", "module newmod"),
    )
    .unwrap();
    fs::create_dir(root.join("site/source-newmod.html")).unwrap();
    assert_rebuild_rejected(&root, &[]);
}

#[test]
fn offline_search_assets_include_keyboard_controls_and_symbol_destinations() {
    let (root, _) = doc(GUIDE, &[]);
    let site = root.join("site");
    let index = fs::read_to_string(site.join("index.html")).unwrap();
    assert!(index.contains(r#"href="reference.css""#));
    assert!(site.join("reference.css").metadata().unwrap().len() > 0);
    assert!(index.contains(r#"src="search.js""#));
    assert!(index.contains(r#"aria-keyshortcuts="/""#));
    let script = fs::read_to_string(site.join("search.js")).unwrap();
    for token in [
        "keydown",
        "'/'",
        "ArrowDown",
        "ArrowUp",
        "Enter",
        "Escape",
        "guide::identity",
        "symbol-fn-guide-identity.html",
    ] {
        assert!(script.contains(token), "search.js missing {token}");
    }
}
