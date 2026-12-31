use axiom::ai::semantic::Workspace;
use std::collections::BTreeMap;

fn open(alias: &str) -> Result<Workspace, String> {
    let app = format!(
        "module app\nimport lib as {alias};\nfn value() -> u64 {{ 1 }}\n\
         fn main() -> u64 {{ app::value() + {alias}::value() }}"
    );
    Workspace::from_files(
        "main.ax".into(),
        BTreeMap::from([
            ("main.ax".into(), app),
            (
                "lib.ax".into(),
                "module lib\npub fn value() -> u64 { 2 }".into(),
            ),
        ]),
    )
}

#[test]
fn alias_cannot_take_the_current_module_prefix() {
    let err = open("app").err().expect("accepted import lib as app");
    assert!(
        err.contains("module 'app' cannot import 'lib' as 'app'"),
        "{err}"
    );
}

#[test]
fn distinct_alias_preserves_both_prefixes() {
    let ws = open("l").unwrap();
    let s = ws.snapshot();
    assert_ne!(
        s.symbol_id("app::value").unwrap(),
        s.symbol_id("lib::value").unwrap()
    );
}
