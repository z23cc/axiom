//! What the commands with `--write` do to the files of the user.

#[path = "support/process.rs"]
mod process;

use axiom::acp::{handle_mcp_message, McpState};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A folder with source files. It is deleted at the end of the test.
struct Folder(PathBuf);

impl Folder {
    fn new(files: &[(&str, &str)]) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("axiom-write-{}-{id}", std::process::id()));
        for (name, text) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        Folder(root)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap()
    }

    /// The exit code and all output of `axiom` with the words of `line`.
    fn axiom(&self, line: &str) -> (Option<i32>, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
        command.args(line.split(' '));
        self.run(command)
    }

    fn run(&self, command: Command) -> (Option<i32>, String) {
        let (status, out, err) = process::run(command, &self.0);
        (status.code(), out + &err)
    }

    fn checks(&self, name: &str) -> bool {
        self.axiom(&format!("check {name}")).0 == Some(0)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn assert_none(faults: Vec<String>) {
    assert!(faults.is_empty(), "{}", faults.join("\n\n"));
}

const COMMENTED: &str = "// SPDX-License-Identifier: MIT
module m

// IMPORTANT
fn hole(x: u64) -> u64
    requires { x < 10 }
    ensures |r| { r == x + 1 }
{ ?todo } // note 1


/* two
   lines */
fn div(a: u64, b: u64) -> u64 { a / b } // caller checks b
fn main() -> u64 { (0xFF) + 1_000 } // end
";

#[test]
fn every_writer_keeps_the_comments_and_the_spelling_of_the_user() {
    let kept = [
        "// SPDX-License-Identifier: MIT\nmodule m\n\n// IMPORTANT\nfn hole(x: u64) -> u64\n",
        "} // note 1\n\n\n/* two\n   lines */\nfn div(a: u64, b: u64) -> u64",
        "{ a / b } // caller checks b\nfn main() -> u64",
        "{ (0xFF) + 1_000 } // end\n",
    ];
    let mut faults = Vec::new();
    for line in [
        "fix m.ax --write",
        "heal m.ax --write",
        "infer-specs m.ax --write",
        "synth m.ax --write",
        "patch m.ax --fn hole --hole todo --expr (x)+1 --write",
        "verify-loop m.ax --iters 100 --write",
        "ship m.ax --iters 100 -o ./bin --write",
    ] {
        let folder = Folder::new(&[("m.ax", COMMENTED)]);
        let (_, out) = folder.axiom(line);
        let text = folder.read("m.ax");
        if text == COMMENTED {
            faults.push(format!("{line}: nothing is written\n{out}"));
        }
        let mut rest = text.as_str();
        for part in kept {
            match rest.split_once(part) {
                Some((_, after)) => rest = after,
                None => faults.push(format!("{line}: lost {part:?}\n{text}")),
            }
        }
        if line.starts_with("patch") && text != COMMENTED.replace("?todo", "(x)+1") {
            faults.push(format!("{line}: more than the hole has changed\n{text}"));
        }
    }
    assert_none(faults);
}

/// A program of more than two disk blocks with a hole that `fix` can fill.
#[cfg(unix)]
fn long_program() -> String {
    let functions = (0..100).map(|n| format!("fn keep{n}(x: str) -> str {{ x }}\n"));
    COMMENTED.to_string() + &functions.collect::<String>()
}

#[cfg(unix)]
#[test]
fn a_write_that_fails_leaves_the_file_and_is_an_error() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let mode = |folder: &Folder, name: &str, mode: u32| {
        fs::set_permissions(folder.path(name), fs::Permissions::from_mode(mode)).unwrap();
    };
    let long = long_program();
    let mut faults = Vec::new();
    for line in [
        "fix m.ax --write",
        "heal m.ax --write",
        "infer-specs m.ax --write",
        "synth m.ax --write",
        "patch m.ax --fn hole --hole todo --expr x+1 --write",
        "verify-loop m.ax --iters 64 --write",
        "ship m.ax --iters 64 -o ./bin --write",
    ] {
        let folder = Folder::new(&[("m.ax", &long)]);
        let mut check = |case: &str, (code, out): (Option<i32>, String)| {
            if folder.read("m.ax") != long {
                let len = folder.read("m.ax").len();
                faults.push(format!("{line}, {case}: {len} of {} bytes", long.len()));
            }
            if code == Some(0) || !out.contains("m.ax") {
                faults.push(format!("{line}, {case}: exit {code:?}\n{out}"));
            }
            let names = fs::read_dir(&folder.0).unwrap();
            for name in names.map(|entry| entry.unwrap().file_name()) {
                if name.to_string_lossy().ends_with(".tmp") {
                    faults.push(format!("{line}, {case}: {name:?} is left"));
                }
            }
        };
        mode(&folder, "m.ax", 0o444);
        check("read-only", folder.axiom(line));
        mode(&folder, "m.ax", 0o640);

        // The limit stands in for a full disk. `ship` stops there before it writes the source.
        let mut limited = Command::new("sh");
        let script = r#"trap "" XFSZ; ulimit -f 2; exec "$0" "$@""#;
        limited.args(["-c", script, env!("CARGO_BIN_EXE_axiom")]);
        limited.args(line.split(' '));
        if !line.starts_with("ship") {
            check("full disk", folder.run(limited));
        }

        // The same command can write, and it keeps the mode of the file and a link to it.
        symlink("m.ax", folder.path("link.ax")).unwrap();
        let (_, out) = folder.axiom(&line.replacen("m.ax", "link.ax", 1));
        let meta = fs::metadata(folder.path("m.ax")).unwrap();
        let link = fs::symlink_metadata(folder.path("link.ax")).unwrap();
        if folder.read("m.ax") == long || !link.is_symlink() {
            faults.push(format!("{line}: nothing is written through a link\n{out}"));
        }
        if meta.permissions().mode() & 0o777 != 0o640 {
            faults.push(format!("{line}: the file has another mode"));
        }
    }
    assert_none(faults);
}

#[cfg(unix)]
#[test]
fn a_workspace_is_written_as_a_whole_or_not_at_all() {
    use std::os::unix::fs::PermissionsExt;
    let a = "module a\nfn low(x: u64) -> u64 { x % 7 }\n";
    let b = "module b\nfn half(x: u64) -> u64 { x / 2 }\n";
    let mut faults = Vec::new();
    for command in ["infer-specs", "heal"] {
        // Whatever file comes first, the other one has to stay as it is.
        for locked in ["ws/a.ax", "ws/b.ax"] {
            let main = "module main\nimport a;\nimport b;\nfn main() -> u64 { low(9) + half(4) }\n";
            let folder = Folder::new(&[("ws/a.ax", a), ("ws/b.ax", b), ("ws/main.ax", main)]);
            let mode = |mode| {
                let permissions = fs::Permissions::from_mode(mode);
                fs::set_permissions(folder.path(locked), permissions).unwrap();
            };
            mode(0o444);
            let (code, out) = folder.axiom(&format!("{command} ws --write"));
            if folder.read("ws/a.ax") != a || folder.read("ws/b.ax") != b {
                faults.push(format!(
                    "{command}: {locked} is locked, the other one changed"
                ));
            }
            if code == Some(0) {
                faults.push(format!("{command}: {locked} is locked, exit 0\n{out}"));
            }
            mode(0o644);
            folder.axiom(&format!("{command} ws --write"));
            if folder.read("ws/a.ax") == a || folder.read("ws/b.ax") == b {
                faults.push(format!("{command}: nothing is written without a lock"));
            }
        }
    }
    assert_none(faults);
}

#[test]
fn clauses_of_a_workspace_use_the_names_of_their_own_file() {
    let a = "module liba
fn lim() -> u64 { 10 }
pub fn scale(x: u64) -> u64 requires { x < lim() } { x * 3 }
";
    let b = "module libb
fn lim() -> u64 { 100 }
pub fn scale(x: u64) -> u64 requires { x < lim() } { x + 100 }
";
    let main = "module main
import liba
import libb
fn main() -> u64 { liba__scale(3) + libb__scale(4) }
";
    let mut faults = Vec::new();
    for command in ["infer-specs", "heal"] {
        let files = [("ws/liba.ax", a), ("ws/libb.ax", b), ("ws/main.ax", main)];
        let folder = Folder::new(&files);
        let (code, out) = folder.axiom(&format!("{command} ws --write"));
        assert_eq!(code, Some(0), "{command}: {out}");
        for (name, old) in &files[..2] {
            assert!(Folder::new(&files).checks(name), "{name}");
            let text = folder.read(name);
            if text.contains("__") || text.matches("lim()").count() != 2 {
                faults.push(format!("{command}: {name} has a name of the merge\n{text}"));
            }
            if text == *old || !folder.checks(name) {
                faults.push(format!(
                    "{command}: {name} got no clause that checks\n{text}"
                ));
            }
        }
    }
    assert_none(faults);
}

#[test]
fn a_function_gets_no_precondition_that_a_file_nobody_read_has_to_meet() {
    // `part(false, 0)` returns 0, but the prover wants `d != 0` for the other branch.
    let lib = "module lib
pub fn part(c: bool, d: u64) -> u64 ensures |r| { r <= 10 } { if c { 10 / d } else { 0 } }
";
    let middle = "module middle\nimport lib;\nfn one() -> u64 { 1 }\n";
    let through = "module top\nimport middle;\nfn main() -> u64 { part(false, 0) }\n";
    let below = "module top\nimport sub::lib;\nfn main() -> u64 { part(false, 0) }\n";
    let mut faults = Vec::new();
    for (case, files) in [
        ("no caller", vec![("sub/lib.ax", lib)]),
        (
            "through a third file",
            vec![
                ("sub/lib.ax", lib),
                ("sub/middle.ax", middle),
                ("sub/top.ax", through),
            ],
        ),
        (
            "from the parent folder",
            vec![("sub/lib.ax", lib), ("top.ax", below)],
        ),
    ] {
        for line in [
            "infer-specs sub/lib.ax --write",
            "heal sub/lib.ax --write",
            "fix sub/lib.ax --write",
        ] {
            let folder = Folder::new(&files);
            let (code, out) = folder.axiom(line);
            let text = folder.read("sub/lib.ax");
            if case == "no caller" {
                if !text.contains("requires { d != 0 }") {
                    faults.push(format!("{line}, {case}: no precondition\n{out}"));
                }
            } else if text != lib {
                faults.push(format!("{line}, {case}: the file has changed\n{text}"));
            } else if code == Some(0) || !out.contains("top.ax") {
                faults.push(format!("{line}, {case}: exit {code:?}\n{out}"));
            }
        }
    }
    assert_none(faults);
}

/// A library and, in a folder beside it, a program that calls it in the wrong order. The library
/// has a link to its own parent folder and one to nothing, and with `linked` one to the program.
#[cfg(unix)]
fn library_with_links(linked: bool) -> Folder {
    use std::os::unix::fs::symlink;
    let folder = Folder::new(&[
        (
            "lib/axiom.toml",
            "[package]\nname = \"lib\"\nentry = \"src/lib.ax\"\n",
        ),
        ("lib/src/lib.ax", CLAMP),
        (
            "app/axiom.toml",
            "[package]\nname = \"app\"\nentry = \"src/app.ax\"\n[dependencies]\nlib = { path = \"../lib/src/lib.ax\" }\n",
        ),
        (
            "app/src/app.ax",
            "module app\nimport lib;\nfn g() -> u64 { return clamp(1, 9, 3); }\n",
        ),
    ]);
    symlink("..", folder.path("lib/src/up")).unwrap();
    symlink("nowhere", folder.path("lib/src/gone.ax")).unwrap();
    if linked {
        symlink("../app/src", folder.path("lib/consumers")).unwrap();
    }
    folder
}

#[cfg(unix)]
const CLAMP: &str = "module lib
fn clamp(x: u64, lo: u64, hi: u64) -> u64 { if x < lo { return lo; } if x > hi { return hi; } return x; }
";

#[cfg(unix)]
#[test]
fn a_caller_behind_a_link_keeps_a_function_as_it_is() {
    let mut faults = Vec::new();
    for command in ["infer-specs", "heal"] {
        for linked in [true, false] {
            let folder = library_with_links(linked);
            assert!(folder.checks("app"));
            let (code, out) = folder.axiom(&format!("{command} lib/src/lib.ax --write"));
            let text = folder.read("lib/src/lib.ax");
            let right = match linked {
                true => code == Some(1) && out.contains("app.ax") && text == CLAMP,
                // Nobody calls it here, so it gets the precondition that `g` does not meet.
                false => code == Some(0) && text.contains("requires { lo <= hi }"),
            };
            if !right {
                faults.push(format!(
                    "{command}, linked: {linked}: exit {code:?}\n{out}\n{text}"
                ));
            }
        }
    }
    assert_none(faults);
}

#[cfg(unix)]
#[test]
fn impact_finds_a_caller_behind_a_link() {
    let folder = library_with_links(true);
    let (code, out) = folder.axiom("impact lib clamp --json");
    assert_eq!(code, Some(0), "{out}");
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["direct_callers"], json!(["g"]), "{out}");
    assert_eq!(report["defining_file"], "lib/src/lib.ax", "{out}");
    // Each file once, whatever leads to it.
    assert_eq!(report["files_scanned"], 2, "{out}");
}

#[test]
fn qualified_calls_of_a_correct_project_stay_as_they_are() {
    let mut faults = Vec::new();
    for command in ["fix", "heal", "verify-loop", "ship"] {
        let folder = Folder::new(&[("keep", "")]);
        assert_eq!(folder.axiom("init p").0, Some(0));
        let main = folder.read("p/src/main.ax");
        assert!(main.contains("u::add_safe(") && folder.checks("p"));
        let (_, out) = folder.axiom(&format!("{command} p/src/main.ax --write"));
        let text = folder.read("p/src/main.ax");
        if !text.contains("u::add_safe(") || !folder.checks("p") {
            faults.push(format!("{command}: {out}\n{text}"));
        }
    }
    assert_none(faults);
}

/// The text that the MCP tool `name` returns for the folder `root`.
fn mcp_write(name: &str, root: &Path) -> String {
    let arguments = json!({"root": root, "write": true});
    let params = json!({"name": name, "arguments": arguments});
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params});
    handle_mcp_message(&mut McpState::default(), &request.to_string()).unwrap()
}

#[cfg(unix)]
#[test]
fn workspace_tools_write_only_files_of_their_folder() {
    let shared = "module shared\nfn half(x: u64) -> u64 { x / 2 }\n";
    let manifest = "[package]\nname = \"app\"\nentry = \"main.ax\"\n[dependencies]\nshared = \"../shared/shared.ax\"\n";
    let app = "module app\nimport shared;\nfn low(x: u64) -> u64 { x % 7 }\nfn main() -> u64 { shared::half(low(9)) }\n";
    let mut faults = Vec::new();
    for how in ["dependency", "link"] {
        for tool in [
            "infer-specs",
            "heal",
            "axiom_infer_specs",
            "axiom_heal_workspace",
        ] {
            let folder = Folder::new(&[("app/main.ax", app), ("shared/shared.ax", shared)]);
            if how == "link" {
                let link = folder.path("app/shared.ax");
                std::os::unix::fs::symlink("../shared/shared.ax", link).unwrap();
            } else {
                fs::write(folder.path("app/axiom.toml"), manifest).unwrap();
            }
            let out = if tool.starts_with("axiom_") {
                mcp_write(tool, &folder.path("app").canonicalize().unwrap())
            } else {
                folder.axiom(&format!("{tool} app --write")).1
            };
            if folder.read("shared/shared.ax") != shared {
                faults.push(format!("{tool}, {how}: a file outside the folder changed"));
            }
            if folder.read("app/main.ax") == app {
                faults.push(format!("{tool}, {how}: its own file got no clause\n{out}"));
            }
        }
    }
    assert_none(faults);
}
