#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

#[path = "doc_web/markdown.rs"]
mod markdown;
#[path = "doc_web/navigation.rs"]
mod navigation;
#[path = "doc_web/relations.rs"]
mod relations;

fn doc(source: &str, flags: &[&str]) -> (temp::TempPath, String) {
    let root = temp::temp_folder();
    std::fs::write(root.join("main.ax"), source).unwrap();
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(["doc", "main.ax", "-o", "site"]).args(flags);
    let (status, out, err) = process::run(command, &root);
    assert!(status.success(), "{flags:?}\n{out}\n{err}");
    (root, err)
}
