#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use std::{fs, process::Command};

const GUIDE: &str = r#"module guide
/// Returns <value> & nothing else.
fn identity(x: u64) -> u64 { x }
priv fn hidden_helper() -> u64 { 42 }
"#;

fn doc(source: &str, flags: &[&str], exit: i32) -> (temp::TempPath, String) {
    let root = temp::temp_folder();
    fs::write(root.join("main.ax"), source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(["doc", "main.ax", "-o", "site"]).args(flags);
    let (status, out, err) = process::run(command, &root);
    assert_eq!(status.code(), Some(exit), "{flags:?}\n{out}\n{err}");
    (root, err)
}

#[test]
fn deny_missing_docs_reports_undocumented_functions_except_private_ones() {
    let flags = &["--deny-missing-docs"];
    doc(GUIDE, flags, 0);

    let source = format!("{GUIDE}fn answer_for_guide() -> u64 {{ 42 }}\n");
    let (_, err) = doc(&source, flags, 1);
    assert!(err.contains("answer_for_guide"), "{err}");
    assert!(!err.contains("hidden_helper"), "{err}");
}

#[test]
fn public_only_omits_private_functions_included_by_default() {
    let (root, _) = doc(GUIDE, &[], 0);
    let html = fs::read_to_string(root.join("site/index.html")).unwrap();
    assert!(html.contains("fn hidden_helper("), "{html}");

    let (root, _) = doc(GUIDE, &["--public-only"], 0);
    let html = fs::read_to_string(root.join("site/index.html")).unwrap();
    assert!(html.contains("fn identity("), "{html}");
    assert!(!html.contains("hidden_helper"), "{html}");
}

#[test]
fn reference_has_stable_anchors_search_and_escaped_docs() {
    let (root, _) = doc(GUIDE, &[], 0);
    let html = fs::read_to_string(root.join("site/index.html")).unwrap();
    assert!(html.contains(r#"id="fn-guide-identity""#), "{html}");
    assert!(
        html.split('<')
            .any(|tag| tag.starts_with("input ")
                && tag.split('>').next().unwrap().contains("search")),
        "{html}"
    );
    assert!(
        html.contains("Returns &lt;value&gt; &amp; nothing else."),
        "{html}"
    );
    assert!(!html.contains("<value>"), "{html}");
}

#[test]
fn private_docs_do_not_carry_over_to_a_public_function_on_the_same_line() {
    let source = r#"module guide
/// Secret.
priv fn hidden() -> u64 { 0 } pub fn visible() -> u64 { 1 }
"#;
    let (root, _) = doc(source, &["--public-only"], 0);
    let html = fs::read_to_string(root.join("site/index.html")).unwrap();
    assert!(html.contains("fn visible("), "{html}");
    assert!(!html.contains("Secret."), "{html}");

    let (_, err) = doc(source, &["--deny-missing-docs"], 1);
    assert!(err.contains("visible"), "{err}");
}

#[test]
fn trait_docs_do_not_document_a_method_on_the_same_line() {
    let source = r#"module guide
/// Counts items.
pub trait Count { fn size(self) -> u64; }
"#;
    let (_, err) = doc(source, &["--deny-missing-docs"], 1);
    assert!(err.contains("Count.size"), "{err}");
}

#[test]
fn separate_impl_blocks_for_the_same_type_have_distinct_article_ids() {
    let source = r#"module guide
struct Rect { w: u64, h: u64 }
impl Rect { fn width(self) -> u64 { self.w } }
impl Rect { fn height(self) -> u64 { self.h } }
"#;
    let (root, _) = doc(source, &[], 0);
    let html = fs::read_to_string(root.join("site/index.html")).unwrap();
    let ids: Vec<_> = html
        .split("<article")
        .skip(1)
        .filter(|article| article.contains("impl Rect"))
        .filter_map(|article| {
            let (attrs, _) = article.split_once('>')?;
            let (_, id) = attrs.split_once(" id=\"")?;
            Some(id.split_once('"')?.0)
        })
        .collect();
    assert_eq!(ids.len(), 2, "{html}");
    assert_ne!(ids[0], ids[1], "{html}");
}
