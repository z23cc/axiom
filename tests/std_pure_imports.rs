use axiom::workspace::load_workspace;
use std::fs;

#[test]
fn imported_pure_stdlib_modules_keep_their_qualified_origins() {
    let root = std::env::temp_dir().join(format!("axiom-std-pure-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let entry = root.join("main.ax");
    fs::write(
        &entry,
        "module demo\nimport std_math;\nimport std_codec;\nfn main() -> u64 { 42 }",
    )
    .unwrap();
    let workspace = load_workspace(&entry);
    fs::remove_file(entry).unwrap();
    fs::remove_dir(root).unwrap();

    let pure = workspace.unwrap().merged.pure_modules;
    for name in ["std_math", "std_codec"] {
        assert!(pure.contains(&format!("<stdlib>/{name}")), "{pure:?}");
        assert!(!pure.contains(name), "{pure:?}");
    }
}
