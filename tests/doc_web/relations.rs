use super::doc;
use std::{fs, path::Path};

fn assert_relation(site: &Path, from: &str, heading: &str, to: &str, label: &str) {
    let html = fs::read_to_string(site.join(format!("symbol-{from}.html"))).unwrap();
    let expected = format!(
        r#"<h3>{heading}</h3><ul><li><a href="symbol-{to}.html"><code>{label}</code></a></li></ul>"#
    );
    assert!(
        html.contains(&expected),
        "{from} missing {expected}\n{html}"
    );
}

#[test]
fn trait_and_impl_pages_link_to_their_own_methods_and_back() {
    let source = r#"module guide
pub trait Area { fn area(self) -> u64; }
pub struct Rect { w: u64, h: u64 }
impl Area for Rect { fn area(self) -> u64 { self.w * self.h } }
"#;
    let (root, _) = doc(source, &[]);
    let site = root.join("site");
    let area = "trait-guide-~41rea";
    let declaration = "trait-guide-~41rea-area";
    let rect = "struct-guide-~52ect";
    let block = "impl-guide-~41rea~20for~20~52ect--area";
    let method = "impl-guide-~41rea~20for~20~52ect-area";

    for owner in [area, rect] {
        assert_relation(
            &site,
            owner,
            "Implementations",
            block,
            "guide::Area for Rect",
        );
    }
    assert_relation(&site, area, "Methods", declaration, "guide::Area.area");
    assert_relation(&site, declaration, "Parent", area, "guide::Area");
    assert_relation(&site, block, "Traits", area, "guide::Area");
    assert_relation(&site, block, "Related types", rect, "guide::Rect");
    assert_relation(&site, block, "Methods", method, "guide::Rect.area");
    assert_relation(&site, method, "Parent", rect, "guide::Rect");
    assert_relation(
        &site,
        method,
        "Implementations",
        block,
        "guide::Area for Rect",
    );
}

#[test]
fn separate_impl_blocks_on_one_line_link_only_to_their_own_methods() {
    let source = r#"module guide
pub struct Rect { w: u64, h: u64 }
impl Rect { pub fn width(self) -> u64 { self.w } } impl Rect { pub fn height(self) -> u64 { self.h } }
"#;
    let (root, _) = doc(source, &[]);
    let site = root.join("site");
    for name in ["width", "height"] {
        let block = format!("impl-guide-~52ect--{name}");
        let method = format!("impl-guide-~52ect-{name}");
        assert_relation(
            &site,
            &block,
            "Methods",
            &method,
            &format!("guide::Rect.{name}"),
        );
        assert_relation(&site, &method, "Implementations", &block, "guide::Rect");
    }
}
