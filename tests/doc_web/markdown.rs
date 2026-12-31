use super::doc;
use std::fs;

#[test]
fn renders_markdown_and_escapes_html_even_in_code() {
    let source = r#"module guide
/// # Overview
/// - **Important**
/// - Use `x < y` & <script>alert(1)</script>
///
/// ```text
/// <b>[literal]</b> & **plain**
/// ```
pub fn identity(x: u64) -> u64 { x }
"#;
    let (root, err) = doc(source, &[]);
    assert!(!err.contains("warning"), "{err}");
    let html = fs::read_to_string(root.join("site/symbol-fn-guide-identity.html")).unwrap();
    for expected in [
        ">Overview</h",
        "<ul>",
        "<li><strong>Important</strong></li>",
        "<li>Use <code>x &lt; y</code> &amp; &lt;script&gt;alert(1)&lt;/script&gt;</li>",
        "</ul>",
    ] {
        assert!(html.contains(expected), "missing {expected} in {html}");
    }
    assert!(!html.contains("<script>alert(1)</script>"), "{html}");
    assert!(
        html.split("<pre").skip(1).any(|block| {
            block.split_once("</pre>").is_some_and(|(code, _)| {
                code.contains("&lt;b&gt;[literal]&lt;/b&gt; &amp; **plain**")
            })
        }),
        "{html}"
    );
}

#[test]
fn resolves_both_link_forms_and_warns_once_per_invalid_link_across_pages() {
    let source = r#"module guide
pub fn identity(x: u64) -> u64 { x }
/// Compare [copy & return](identity) and [identity] here.
/// See [missing_item] and [unsafe example](javascript:evil).
pub fn example() -> u64 { 1 }
"#;
    let (root, err) = doc(source, &[]);
    let html = fs::read_to_string(root.join("site/symbol-fn-guide-example.html")).unwrap();
    let (_, docs) = html.split_once("Compare ").unwrap();
    let (links, rest) = docs.split_once(" here.").unwrap();
    assert_eq!(
        links
            .matches(r#"href="symbol-fn-guide-identity.html"#)
            .count(),
        2,
        "{links}"
    );
    assert!(links.contains("copy &amp; return</a>"), "{links}");
    assert!(links.contains(">identity</"), "{links}");
    let (_, invalid) = rest.split_once("See ").unwrap();
    let (invalid, _) = invalid.split_once('.').unwrap();
    assert!(!invalid.contains("href="), "{invalid}");

    let warnings: Vec<_> = err
        .lines()
        .filter(|line| line.contains("warning"))
        .collect();
    assert_eq!(warnings.len(), 2, "{err}");
    assert!(
        warnings.iter().any(|line| line.contains("missing_item")),
        "{err}"
    );
    assert!(
        warnings
            .iter()
            .any(|line| line.contains("unsafe") || line.contains("javascript")),
        "{err}"
    );
}
