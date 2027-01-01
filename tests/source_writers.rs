//! What the commands with `--write` do to the files of the user.

use crate::support::process;

use axiom::acp::{McpState, handle_mcp_message};
use axiom::ai::patch::{PatchOp, apply_transactional_patch};
use axiom::parser::parse_module;
use axiom::rewrite::rewrite;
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
        // The commands look for callers in every folder above, so a file that someone left in the
        // temporary folder of the system would change the result.
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("axiom-write-{}-{id}", std::process::id()));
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
    use std::os::unix::fs::{PermissionsExt, symlink};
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

#[test]
fn only_a_caller_that_does_not_meet_the_new_precondition_stops_the_write() {
    let lib = "module lib\npub fn div(a: u64, b: u64) -> u64 { a / b }\n";
    let mut faults = Vec::new();
    for (caller, written) in [
        ("fn g() -> u64 { div(8, 2) }", true),
        ("fn g(b: u64) -> u64 requires { b > 3 } { div(8, b) }", true),
        ("fn g(b: u64) -> u64 { div(8, b) }", false),
        ("fn g() -> u64 { div(8, 2) + }", false),
        ("test \"t\" { assert(div(8, 2) == 4); }", true),
        // It passes with most random numbers, not with all of them.
        (
            "test \"t\" { assert(div(8, Rand.range(0, 1000000)) <= 8); }",
            false,
        ),
    ] {
        for command in ["infer-specs", "heal"] {
            let top = format!("module top\nimport lib;\n{caller}\n");
            let folder = Folder::new(&[("lib.ax", lib), ("top.ax", &top)]);
            let (code, out) = folder.axiom(&format!("{command} lib.ax --write"));
            let text = folder.read("lib.ax");
            let right = if written {
                code == Some(0) && text.contains("requires { b != 0 }") && folder.checks("top.ax")
            } else {
                code == Some(1) && text == lib && out.contains("top.ax")
            };
            if !right {
                faults.push(format!("{command}, {caller}: exit {code:?}\n{out}\n{text}"));
            }
        }
    }
    assert_none(faults);
}

#[test]
fn a_new_clause_does_not_move_a_brace_on_its_own_line() {
    let old = "module m

fn div(a: u64, b: u64) -> u64
  {
    a / b
  }

fn low(a: u64) -> u64 /* why */

{ // body
    a % 7
}

fn half(a: u64, b: u64) -> u64 // note
\t{ a / b }
";
    let mut faults = Vec::new();
    for command in ["infer-specs", "heal"] {
        let folder = Folder::new(&[("m.ax", old)]);
        let (code, out) = folder.axiom(&format!("{command} m.ax --write"));
        assert_eq!(code, Some(0), "{command}: {out}");
        let text = folder.read("m.ax");
        let is_clause =
            |line: &&str| line.starts_with("    requires { ") || line.starts_with("    ensures |");
        let (clauses, rest): (Vec<&str>, Vec<&str>) = text.lines().partition(is_clause);
        if clauses.len() < 5 || rest != old.lines().collect::<Vec<_>>() {
            faults.push(format!("{command}:\n{text}"));
        }
    }
    assert_none(faults);
}

#[test]
fn a_statement_goes_in_front_of_the_brackets_of_an_expression() {
    let mut faults = Vec::new();
    for (ty, last) in [
        ("u64", "(a + b) / b"),
        ("u64", "((a + b) / b) + 1"),
        ("u64", "( // why\n        a + b) / b"),
        ("u64", "(a)"),
        ("u64", "(v)[0]"),
        ("u64", "(v).len() + (b)"),
        ("()", "(v).push(1);"),
        ("(u64, u64)", "((a + b), b)"),
        // These were right before, too.
        ("u64", "id((a + b) / b)"),
        ("u64", "return (a + b) / b;"),
        ("bool", "!(a == b)"),
    ] {
        for before in ["\n    ", " // note\n    // about it\n    "] {
            let program = |added: &str| {
                format!(
                    "module m\nfn id(x: u64) -> u64 {{ x }}
fn f(a: u64, b: u64, v: Vec<u64>) -> {ty} {{\n    let x = a;{before}{added}{last}\n}}\n"
                )
            };
            let (old, new) = (program(""), program("let t = 1;\n    "));
            let found = rewrite(&old, &parse_module(&new).unwrap());
            if found.as_ref() != Ok(&new) {
                faults.push(format!("{found:?} and not\n{new}"));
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

const LIB: &str = "module lib // keep
pub table Accounts { n: u64 }
pub fn open(n: u64) -> u64 uses { Accounts } { let k = Accounts.insert(n); Accounts.len() }
pub fn eat(take v: Vec<u64>) -> u64 { v.len() }
pub fn small(x: u64) -> bool ensures |r| { r == (x < 10) } { x < 10 }
pub fn half(x: u64) -> u64 { x / 2 }
";

#[test]
fn a_repair_writes_the_names_of_an_import_as_the_file_does() {
    let main = "// SPDX-License-Identifier: MIT
module main
import lib;

// IMPORTANT
fn start(x: u64) -> u64 { lib::open(x) } // note 1
fn feed() -> u64 { let v = [1, 2]; lib::eat(v) } /* note 2 */
fn next(x: u64) -> u64
    requires { lib::small(x) } // note 3
    ensures |r| { r == x + 1 }
{ ?todo }
fn main() -> u64 uses { lib::Accounts } { start(1) + feed() + next(4) } // end
";
    let fixed = main
        .replace(
            "fn start(x: u64) -> u64 {",
            "fn start(x: u64) -> u64\n    uses { lib::Accounts }\n{",
        )
        .replace("eat(v)", "eat(take v)")
        .replace("?todo", "x + 1");
    let alias = |text: &str| {
        let text = text.replace("lib::", "l::");
        text.replace("import lib;", "import lib as l;")
    };
    for tool in ["fix", "synth", "verify-loop"] {
        for (old, new) in [
            (main.to_owned(), fixed.clone()),
            (alias(main), alias(&fixed)),
        ] {
            let folder = Folder::new(&[("lib.ax", LIB), ("main.ax", &old)]);
            let (_, out) = folder.axiom(&format!("{tool} main.ax --write"));
            assert_eq!(folder.read("main.ax"), new, "{tool}: {out}");
            assert_eq!(folder.read("lib.ax"), LIB, "{tool}");
            assert!(folder.checks("main.ax"), "{tool}");
        }
    }
}

#[test]
fn fix_reports_a_fault_of_an_import_and_changes_nothing() {
    let main = "module main\nimport lib;\nfn main() -> u64 { lib::f(4) }\n";
    for (g, report) in [
        ("fn g(x: u64) -> u64 { missing(x) }", "lib.ax:2:"),
        (
            "table T { n: u64 }\nfn g() -> u64 { T.len() }",
            "[UNDECLARED_EFFECT] lib.ax:3:",
        ),
        (
            "fn g(x: u64) -> u64 ensures |r| { r == x } { ?h }",
            "?h in `lib__g` (lib.ax:2:",
        ),
        (
            "fn g(x: u64) -> u64 requires { x < 9 } ensures |r| { r == x } { x + 1 }",
            "Proof Failed (SMT_T1)  lib__g",
        ),
    ] {
        let lib = format!("module lib\n{g}\npub fn f(x: u64) -> u64 {{ x }}\n");
        let folder = Folder::new(&[("lib.ax", &lib), ("main.ax", main)]);
        let (code, out) = folder.axiom("fix main.ax --write");
        assert_eq!(code, Some(2), "{g}: {out}");
        assert!(out.contains(report), "{g}: {out}");
        assert!(!out.contains("lib::f"), "{g}: {out}");
        assert_eq!(folder.read("main.ax"), main, "{g}");
        assert_eq!(folder.read("lib.ax"), lib);
    }
}

#[test]
fn verify_loop_proves_and_tests_a_file_with_its_imports() {
    let twice = "fn twice(x: u64) -> u64 requires { x < 100 } ensures |r| { r == x * 2 } { x * 2 }";
    for (import, call) in [
        ("lib", "lib::half(twice(4)) == 4"),
        (
            "std_json_value",
            "std_json_value::json_as_u64(std_json_value::json_value(\"8\")) == twice(4)",
        ),
    ] {
        for (call, code, tests) in [
            (call.to_owned(), 0, "tests: 1/1 passed"),
            (format!("!({call})"), 2, "tests: 0/1 passed"),
        ] {
            let main = format!(
                "module main\nimport {import};\n{twice}\ntest \"call\" {{ assert({call}); }}\nfn main() -> u64 {{ twice(4) }}\n"
            );
            let folder = Folder::new(&[("lib.ax", LIB), ("main.ax", &main)]);
            let (found, out) = folder.axiom("verify-loop main.ax --iters 100 --write");
            assert_eq!(found, Some(code), "{main}{out}");
            assert!(out.contains(tests), "{main}{out}");
            assert_eq!(folder.read("main.ax"), main, "{out}");
        }
    }
}

#[test]
fn infer_specs_of_a_file_changes_no_import() {
    let main = "module main
import std_json_value;
import lib;
fn low(x: u64) -> u64 { x % 7 } // keep
fn main() -> u64 { low(lib::half(9)) }
";
    let files = [("ws/lib.ax", LIB), ("ws/main.ax", main)];
    for (target, lib_changes) in [("ws/main.ax", false), ("ws", true)] {
        let folder = Folder::new(&files);
        let (code, out) = folder.axiom(&format!("infer-specs {target} --write"));
        assert_eq!(code, Some(0), "{target}: {out}");
        let text = folder.read("ws/main.ax");
        assert!(text.contains("res < 7"), "{target}: {text}");
        assert!(text.contains("{ x % 7 } // keep\n"), "{target}: {text}");
        let lib = folder.read("ws/lib.ax");
        assert_eq!(lib != LIB, lib_changes, "{target}: {lib}");
        assert!(folder.checks("ws/main.ax"), "{target}: {text}\n{lib}");
    }
}

#[test]
fn a_patch_cannot_change_what_a_contract_calls() {
    let main = "module main
import lib;
type Small = u64 where is_small(self);
struct S { limit: u64 }
impl S { fn cap(self) -> u64 { under(9) } }
fn is_small(x: u64) -> bool { x < 10 }
fn under(x: u64) -> u64 { x }
fn bound(x: u64) -> u64 { inner(x) }
fn inner(x: u64) -> u64 { x }
fn needs(x: u64) -> bool { x < 50 }
fn passed(x: u64) -> bool { x < 60 }
fn holds(f: fn(u64) -> bool, x: u64) -> bool { f(x) }
fn limit(x: u64) -> u64 { x }
fn free(x: u64) -> u64 { x }
fn open(x: u64) -> u64 { ?h }
fn low(x: u64, s: S) -> u64
    requires { needs(x), holds(passed, x), s.limit < 5, x < s.cap(), x < open(x) }
    ensures |r| { r <= bound(x) }
{ lib::half(x) }
fn pair(p: (u64, u64)) -> u64 { let (a, b) = p; let (c, d) = (a, 2); a / 2 + b / 2 + c / 4 + d }
fn main() -> u64 { free(limit(1)) }
";
    for (function, change, is_allowed) in [
        ("needs", "--body {x<60}", false),
        ("bound", "--body {inner(x)/1}", false),
        ("inner", "--body {x/1}", false),
        ("under", "--body {x/1}", false),
        ("passed", "--body {x<50}", false),
        ("is_small", "--body {x<11}", false),
        ("limit", "--body {x/1}", true),
        ("free", "--body {lib::half(x)}", true),
        ("low", "--body {lib::half(x)/1}", true),
        ("open", "--hole h --expr x+1", true),
    ] {
        let folder = Folder::new(&[("lib.ax", LIB), ("main.ax", main)]);
        let line = format!("patch main.ax --fn {function} {change} --write");
        let (code, out) = folder.axiom(&line);
        assert_eq!(code, Some(if is_allowed { 0 } else { 2 }), "{line}: {out}");
        assert_eq!(folder.read("main.ax") != main, is_allowed, "{line}: {out}");
        let reason = format!("a contract that calls `{function}` now means something else");
        assert_eq!(out.contains(&reason), !is_allowed, "{line}: {out}");
    }
}

const REWRITERS: [&str; 6] = [
    "fix main.ax --write",
    "heal main.ax --write",
    "synth main.ax --write",
    "verify-loop main.ax --iters 10 --write",
    "infer-specs main.ax --write",
    "patch main.ax --fn low --body {1} --write",
];

#[test]
fn a_file_that_cannot_be_read_with_its_imports_is_not_written() {
    let main = "module main\nimport nowhere;\nfn low() -> u64 { let x = 1; x = 2; x }\n";
    for line in REWRITERS {
        let folder = Folder::new(&[("lib.ax", LIB), ("main.ax", main)]);
        let (code, out) = folder.axiom(line);
        assert_eq!(code, Some(1), "{line}: {out}");
        assert!(out.contains("imports 'nowhere'"), "{line}: {out}");
        assert_eq!(folder.read("main.ax"), main, "{line}");
    }
}

#[test]
fn a_function_can_have_the_name_of_a_variable_of_an_import() {
    let lib = "module lib\npub fn id(size: u64) -> u64 { let count = size; count }\n";
    let mut faults = Vec::new();
    for (import, name) in [
        ("lib", "size"),
        ("lib", "count"),
        ("std_json_value", "value"),
        ("std_json_value", "key"),
    ] {
        let main = format!(
            "module main\nimport {import};\nfn low() -> u64 {{ 2 }}\nfn {name}(x: u64) -> u64 requires {{ x < 9 }} ensures |r| {{ r == x + 1 }} {{ ?h }}\nfn main() -> u64 {{ {name}(1) }}\n"
        );
        for line in REWRITERS {
            let folder = Folder::new(&[("lib.ax", lib), ("main.ax", &main)]);
            let (_, out) = folder.axiom(line);
            if folder.read("main.ax") == main {
                faults.push(format!("{import}, {name}, {line}: {out}"));
            }
        }
    }
    assert_none(faults);
}

#[test]
fn infer_specs_writes_no_name_of_the_joined_module() {
    let lib = "module lib
pub fn total(amt: u64, fee: u64) -> u64 { amt / 2 + fee / 2 }
pub fn bind(x: u64) -> u64 ensures |out| { out == x + 1 } { x + 1 }
pub fn count(n: u64) -> u64 requires { n < 1000 } {
    let mut seen = 0;
    while seen < n { seen += 1; }
    seen
}
";
    let main = "module main
import lib;
table fee { v: u64 }
fn out() -> u64 { 1 }
fn seen(x: u64) -> u64 { x % 7 }
fn main() -> u64 { lib::total(10, 2) + lib::bind(4) + lib::count(3) + seen(9) }
";
    let calc = "module m
fn step(n: u64) -> u64 { n }
fn calc(step: u64) -> u64 { let a = m::step(0); step / 2 + a / 2 }
fn main() -> u64 { calc(4) }
";
    let count = "module m
fn seen(n: u64) -> u64 { n }
fn count(n: u64) -> u64 requires { n < 1000 } ensures |r| { r == n } {
    let a = m::seen(0);
    let mut seen = 0;
    while seen < n { seen += 1; }
    seen
}
fn main() -> u64 { count(3) }
";
    let proven = lib.replace("x + 1", "x / 2");
    let project = vec![("ws/lib.ax", lib), ("ws/main.ax", main)];
    let of_proven = vec![("ws/lib.ax", proven.as_str()), ("ws/main.ax", main)];
    for (line, entry, files, clause) in [
        ("infer-specs ws", "ws/main.ax", project.clone(), "(fee / 2)"),
        ("heal ws", "ws/main.ax", project, "invariant { seen <= n }"),
        ("infer-specs ws/main.ax", "ws/main.ax", of_proven, "res < 7"),
        ("infer-specs m.ax", "m.ax", vec![("m.ax", calc)], "<= step"),
        (
            "infer-specs m.ax",
            "m.ax",
            vec![("m.ax", count)],
            "invariant { seen <= n }",
        ),
    ] {
        let folder = Folder::new(&files);
        let (code, out) = folder.axiom(&format!("{line} --write"));
        let texts: String = files.iter().map(|(name, _)| folder.read(name)).collect();
        assert_eq!(code, Some(0), "{line}: {out}");
        assert!(!texts.contains("__"), "{line}: {texts}");
        assert!(texts.contains(clause), "{line}: {texts}");
        assert!(folder.checks(entry), "{line}: {texts}");
    }
}

#[test]
fn a_report_shows_the_clauses_as_they_are_in_the_files() {
    let lib = "module lib
pub fn total(amt: u64, fee: u64) -> u64 { amt / 2 + fee / 2 }
pub fn count(n: u64) -> u64 requires { n < 1000 } {
    let mut seen = 0;
    while seen < n { seen += 1; }
    seen
}
";
    let main = "module main
import lib;
fn fee(x: u64) -> u64 { x % 7 }
fn seen(x: u64) -> u64 { x % 5 }
fn main() -> u64 { lib::total(10, 2) + fee(9) + lib::count(3) + seen(9) }
";
    let mut faults = Vec::new();
    for command in ["infer-specs", "heal"] {
        let folder = Folder::new(&[("ws/lib.ax", lib), ("ws/main.ax", main)]);
        let (code, out) = folder.axiom(&format!("{command} ws --write"));
        assert_eq!(code, Some(0), "{command}: {out}");
        let texts = folder.read("ws/lib.ax") + &folder.read("ws/main.ax");
        for (kind, name) in [("ensures { ", "fee / 2"), ("invariant { ", "seen <= n")] {
            let shown = out.lines().filter_map(|line| line.split_once(kind));
            let shown: Vec<_> = shown.map(|(_, c)| c.rsplit_once(" }").unwrap().0).collect();
            if !shown.iter().any(|clause| clause.contains(name)) {
                faults.push(format!("{command}: no {kind}{name}\n{out}"));
            }
            for clause in shown.iter().filter(|clause| !texts.contains(**clause)) {
                faults.push(format!("{command}: `{clause}` is not in the files"));
            }
        }
        if out.contains("__local") {
            faults.push(format!("{command}: a name of the joined module\n{out}"));
        }
    }
    assert_none(faults);
}

#[test]
fn a_file_can_have_the_names_that_the_joined_module_gives() {
    let method = "module main
struct A { v: u64 }
impl A { fn get(self) -> u64 { self.v } }
fn A__get(x: u64) -> u64 requires { x < 9 } ensures |r| { r == x + 1 } { ?h }
fn main() -> u64 { let a = new A { v: 3 }; a.get() + A__get(4) }
";
    let json = "module main
import std_json_value;
struct Json { v: u64 }
fn next(x: u64) -> u64 requires { x < 9 } ensures |r| { r == x + 1 } { ?h }
fn main() -> u64 { let j = new Json { v: 3 }; j.v + next(4) }
";
    let option = "module main
import std_math;
enum Option { No, Yes { v: u64 } }
fn next(x: u64) -> u64 requires { x < 9 } ensures |r| { r == x + 1 } { ?h }
fn main() -> u64 { let o = new Option.Yes { v: 3 }; match o { Option.No => 0, Option.Yes as y => y.v + next(4) } }
";
    let mut faults = Vec::new();
    for (main, name) in [(method, "A__get"), (json, "next"), (option, "next")] {
        let filled = format!(
            "COMMITTED (fill_hole) on `{name}` | Axioms Locked: true | Verification: ✓ Proven"
        );
        for (line, code, report) in [
            ("fix main.ax --write".to_owned(), 0, "fully_proven=true"),
            // `main` has no contract, and `synth` wants a proof of every function.
            ("synth main.ax --write".to_owned(), 2, "Z3-proved `?h`"),
            (
                "ship main.ax --iters 10 -o ./bin --write".to_owned(),
                0,
                "SHIPPED",
            ),
            (
                format!("patch main.ax --fn {name} --hole h --expr x+1 --write"),
                0,
                &filled,
            ),
            (
                format!("patch main.ax --fn {name} --hole h --expr x+2 --write"),
                2,
                "Z3 proof failed",
            ),
        ] {
            let folder = Folder::new(&[("main.ax", main)]);
            let (found, out) = folder.axiom(&line);
            let text = folder.read("main.ax").replace("x+1", "x + 1");
            let is_filled = text == main.replace("?h", "x + 1");
            if found != Some(code) || !out.contains(report) || is_filled == line.contains("x+2") {
                faults.push(format!("{line}: exit {found:?}\n{out}\n{text}"));
            }
        }
        let folder = Folder::new(&[("main.ax", &main.replace("?h", "x + 1"))]);
        let (code, out) = folder.axiom("infer-specs main.ax --write");
        if code != Some(0) || !folder.checks("main.ax") {
            faults.push(format!("infer-specs: exit {code:?}\n{out}"));
        }
    }
    assert_none(faults);
}

#[test]
fn a_file_is_proven_only_by_its_own_proofs_and_tests() {
    let lib = "module lib // keep
pub fn id(x: u64) -> u64 ensures |r| { r == x } { x }
test \"id\" { assert(id(1) == 1); }
";
    let bare = "module main
import lib;
fn same(x: u64) -> u64 { x / 1 }
fn main() -> u64 { same(lib::id(43)) }
";
    let proof = bare.replace("{ x / 1 }", "ensures |r| { r == x } { x / 1 }");
    let test = format!("{bare}test \"same\" {{ assert(same(2) == 2); }}\n");
    let mut faults = Vec::new();
    for (case, main, fix, verify) in [
        ("neither", bare, 2, 2),
        ("a proof", &proof, 0, 0),
        ("a test", &test, 2, 0),
        ("a test that fails", &test.replace("== 2", "== 3"), 2, 2),
    ] {
        let folder = Folder::new(&[("lib.ax", lib), ("main.ax", main)]);
        let mut lines = vec![
            ("fix main.ax --write", fix, ""),
            ("verify-loop main.ax --iters 10 --write", verify, ""),
            ("ship main.ax --iters 10 -o ./llvm --write", verify, "llvm"),
        ];
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            lines.push((
                "ship main.ax --iters 10 --fast -o ./fast --write",
                verify,
                "fast",
            ));
        }
        for (line, code, program) in lines {
            let (found, out) = folder.axiom(line);
            if found != Some(code) {
                faults.push(format!("{case}, {line}: exit {found:?}\n{out}"));
            }
            let path = folder.path(program);
            if program.is_empty() {
                continue;
            }
            if path.exists() != (code == 0) {
                faults.push(format!(
                    "{case}, {line}: the program exists: {}",
                    path.exists()
                ));
            } else if code == 0 {
                let (_, out) = folder.run(Command::new(path));
                if !out.trim_end().ends_with("] 43") {
                    faults.push(format!("{case}, {line}: {out}"));
                }
            }
        }
        assert_eq!(folder.read("lib.ax"), lib, "{case}");
        assert_eq!(folder.read("main.ax"), main, "{case}");
    }
    assert_none(faults);
}

#[test]
fn heal_repairs_and_proves_a_file_with_its_imports() {
    let main = "// SPDX-License-Identifier: MIT
module main
import lib as z;

// IMPORTANT
fn low(x: u64) -> u64 { x % 7 } // note 1
fn feed() -> u64 { let v = [1, 2]; z::eat(v) } /* note 2 */
fn next(x: u64) -> u64 requires { x < 9 } ensures |r| { r == x + 1 } { ?h }
fn main() -> u64 { feed() + z::half(low(9)) + next(4) } // end
";
    let healed = main
        .replace(
            "fn low(x: u64) -> u64 {",
            "fn low(x: u64) -> u64\n    ensures |res| { res == (x % 7), res < 7, res <= x }\n{",
        )
        .replace("eat(v)", "eat(take v)")
        .replace("?h", "x + 1");
    let folder = Folder::new(&[("lib.ax", LIB), ("main.ax", main)]);
    let (code, out) = folder.axiom("heal main.ax --write");
    assert_eq!(code, Some(0), "{out}");
    assert_eq!(folder.read("main.ax"), healed, "{out}");
    assert_eq!(folder.read("lib.ax"), LIB);
    assert!(folder.checks("main.ax"));

    let main = "module main\nimport lib;\nfn main() -> bool { lib::small(4) }\n";
    let folder = Folder::new(&[("lib.ax", LIB), ("main.ax", main)]);
    assert!(folder.checks("main.ax"));
    let (code, out) = folder.axiom("heal main.ax --write");
    assert_eq!(code, Some(2), "{out}");
    assert!(out.contains("Audit Gate: ✗ FAILED"), "{out}");
    assert_eq!(folder.read("main.ax"), main);
}

#[test]
fn the_heal_tool_repairs_a_source_text() {
    let source = "module m
import std_math;
fn next(x: i64) -> i64 requires { x < 9 } ensures |r| { r == x + 1 } { ?h } // keep
fn main() -> i64 { std_math::max(next(4), 2) }
";
    let arguments = json!({"source": source});
    let report = mcp_text("axiom_heal_workspace", arguments);
    let report: serde_json::Value = serde_json::from_str(&report).unwrap();
    assert_eq!(
        report["healed_source"],
        source.replace("?h", "x + 1"),
        "{report}"
    );
    assert_eq!(report["audit_gate_passed"], true, "{report}");
}

#[test]
fn a_variable_with_the_name_of_an_imported_function_keeps_its_name() {
    let lib = "module lib
pub fn size(x: u64) -> u64 requires { x < 100 } ensures |r| { r == x + 1 } { x + 1 }
";
    let hole = "module main
import lib
fn f(x: u64) -> u64
    requires { x < 50 }
    ensures |r| { r == x + 1 }
{
    let size: u64 = size(x);
    ?h
}
";
    let qualified = hole.replace("x < 50", "x < 50, lib::size(x) > 0");
    let assigned = hole.replace("?h", "size = x + 1;\n    size");
    let mut faults = Vec::new();
    for (main, old, new) in [
        (hole, "?h", "size"),
        (&qualified, "?h", "size"),
        (&assigned, "let size", "let mut size"),
    ] {
        for tool in ["fix", "synth", "heal"] {
            let folder = Folder::new(&[("lib.ax", lib), ("main.ax", main)]);
            let (code, out) = folder.axiom(&format!("{tool} main.ax --write"));
            let text = folder.read("main.ax");
            if code != Some(0) || text != main.replace(old, new) || !folder.checks("main.ax") {
                faults.push(format!("{tool}: exit {code:?}\n{out}\n{text}"));
            }
        }
    }
    assert_none(faults);
}

#[test]
fn infer_specs_gives_a_function_no_clause_of_one_with_a_joined_name() {
    let main = "module m
fn m__f(a: u64, b: u64) -> u64 { a / b }
fn f(a: u64, b: u64) -> u64 { a + b }
";
    let folder = Folder::new(&[("m.ax", main)]);
    let (code, out) = folder.axiom("infer-specs m.ax --write");
    assert_eq!(code, Some(0), "{out}");
    let text = folder.read("m.ax");
    let (joined, own) = text.split_once("\nfn f(").unwrap();
    assert!(joined.contains("requires { b != 0 }"), "{text}");
    assert!(joined.contains("res == (a / b)"), "{text}");
    assert!(!own.contains("b != 0") && !own.contains("a / b"), "{text}");
    assert!(own.contains("res == (a + b)"), "{text}");
    assert!(folder.checks("m.ax"), "{text}");
}

#[test]
fn a_proof_of_a_generic_function_counts() {
    let main = "module m
fn pick<T>(x: u64, y: T) -> u64 requires { x < 10 } ensures |r| { r == x + 1 } { x + 1 }
fn main() -> u64 { let o: Option<u64> = new Option<u64>.Some { value: pick(3, 4) }; o.unwrap_or(0) }
";
    let folder = Folder::new(&[("m.ax", main)]);
    for line in [
        "fix m.ax --write",
        "verify-loop m.ax --iters 10 --write",
        "heal m.ax --write",
        "ship m.ax --iters 10 -o ./bin --write",
    ] {
        let (code, out) = folder.axiom(line);
        assert_eq!(code, Some(0), "{line}: {out}");
        assert_eq!(folder.read("m.ax"), main, "{line}");
    }
}

#[test]
fn a_field_or_a_variable_does_not_lock_a_function_of_the_same_name() {
    let field = "module m
struct P { size: u64 }
fn size(x: u64) -> u64 { x + 1 }
fn mk(x: u64) -> P requires { x < 10 } ensures |r| { r == new P { size: x } } { new P { size: x } }
";
    let variable = "module m
fn half(x: u64) -> u64 { x / 2 }
fn lim(x: u64) -> u64 { let half: u64 = x; half + 1 }
fn f(x: u64) -> u64 requires { x < 10 } ensures |r| { r < lim(x) } { x }
";
    for (main, function, body, is_allowed) in [
        (field, "size", "{x+2}", true),
        (variable, "half", "{x/3}", true),
        (variable, "lim", "{x+2}", false),
    ] {
        let folder = Folder::new(&[("m.ax", main)]);
        let line = format!("patch m.ax --fn {function} --body {body} --write");
        let (code, out) = folder.axiom(&line);
        assert_eq!(code, Some(if is_allowed { 0 } else { 2 }), "{line}: {out}");
        assert_eq!(folder.read("m.ax").contains(body), is_allowed, "{line}");
        let reason = format!("a contract that calls `{function}` now means something else");
        assert_eq!(out.contains(&reason), !is_allowed, "{line}: {out}");
    }
}

#[test]
fn an_effect_is_written_with_the_alias_of_its_module() {
    let lib = "module lib
pub effect Log { fn info() -> (); }
pub fn ping() uses { Log } {}
";
    let main = "module main
import lib as z;
fn low() -> u64 ensures |r| { r == 0 } { z::ping(); 0 }
";
    let folder = Folder::new(&[("lib.ax", lib), ("main.ax", main)]);
    let (code, out) = folder.axiom("fix main.ax --write");
    let text = folder.read("main.ax");
    assert_eq!(code, Some(0), "{out}");
    assert!(text.contains("uses { z::Log }"), "{text}");
    assert!(folder.checks("main.ax"), "{text}");
}

#[test]
fn an_effect_of_a_module_that_the_file_does_not_import_is_not_written() {
    let db = "module db\npub table Accounts { n: u64 }\n";
    let lib = "module lib
import db;
pub fn touch() -> u64 uses { db::Accounts } { db::Accounts.len() }
";
    let main = "module main
import lib;
fn low() -> u64 ensures |r| { r < 1 } { let x = lib::touch(); 0 }
";
    for line in [
        "fix main.ax --write",
        "synth main.ax --write",
        "verify-loop main.ax --iters 10 --write",
        "ship main.ax --iters 10 -o ./bin --write",
    ] {
        let folder = Folder::new(&[("db.ax", db), ("lib.ax", lib), ("main.ax", main)]);
        let (code, out) = folder.axiom(line);
        assert_eq!(code, Some(2), "{line}: {out}");
        assert_eq!(folder.read("main.ax"), main, "{line}");
    }
}

#[test]
fn a_patch_locks_the_functions_that_a_contract_means() {
    let lib = "module lib
pub struct L { pub v: u64 }
impl L { pub fn far(self) -> u64 { ?todo } }
";
    let main = "module main
import lib;
struct D { v: u64 }
impl D { fn near(self) -> u64 { ?todo } }
fn near(x: u64) -> bool { x >= 100 }
fn far(x: u64) -> bool { x >= 100 }
fn res(x: u64) -> u64 { x }
fn low() -> u64 ensures |res| { near(res), far(res) } { 100 }
";
    for (function, body, is_allowed) in [
        ("near", "{x>=1}", false),
        ("far", "{x>=1}", false),
        ("res", "{x/1}", true),
    ] {
        let folder = Folder::new(&[("lib.ax", lib), ("main.ax", main)]);
        let line = format!("patch main.ax --fn {function} --body {body} --write");
        let (code, out) = folder.axiom(&line);
        assert_eq!(code, Some(if is_allowed { 0 } else { 2 }), "{line}: {out}");
        assert_eq!(folder.read("main.ax") != main, is_allowed, "{line}: {out}");
        let reason = format!("a contract that calls `{function}` now means something else");
        assert_eq!(out.contains(&reason), !is_allowed, "{line}: {out}");
    }
}

#[test]
fn a_new_function_cannot_take_the_place_of_one_that_a_contract_calls() {
    let main = "module main
import std_math;
type T = i64 where max(self, 100) == self;
fn low() -> T { 100 }
";
    for (function, is_allowed) in [
        ("fn max(a: i64, b: i64) -> i64 { a }", false),
        // `x` is a parameter of functions in `std_math`.
        ("fn x(a: i64, b: i64) -> i64 { a }", true),
    ] {
        let op = PatchOp::AddFn {
            fn_src: function.into(),
        };
        let out = apply_transactional_patch(main, &op).unwrap();
        assert_eq!(out.committed, is_allowed, "{function}: {}", out.summary);
        assert_eq!(out.axioms_preserved, is_allowed, "{function}");
    }
}

#[test]
fn synth_proves_a_file_next_to_generic_functions() {
    let lib = "module lib
pub struct Boxed<T> { pub v: T }
pub fn wrap<T>(v: T) -> Boxed<T> { new Boxed<T> { v: v } }
";
    let double =
        "fn double(x: u64) -> u64 requires { x <= 1000 } ensures |r| { r == x * 2 } { ?h }";
    for (import, item) in [
        (
            "import lib;",
            "test \"wrap\" { let b = lib::wrap(double(5)); assert(b.v == 10); }",
        ),
        (
            "",
            "fn zero(o: Option<u64>) -> u64 ensures |r| { r == 0 } { 0 }",
        ),
    ] {
        let main = format!("module main\n{import}\n{double}\n{item}\n");
        let folder = Folder::new(&[("lib.ax", lib), ("main.ax", &main)]);
        let (code, out) = folder.axiom("synth main.ax --write");
        assert_eq!(code, Some(0), "{main}{out}");
        assert!(out.contains("fully_proven=true"), "{main}{out}");
        assert_eq!(folder.read("main.ax"), main.replace("?h", "x * 2"));
    }
}

#[test]
fn fix_repairs_a_function_on_the_lines_of_a_method_of_an_import() {
    let lib = "module lib
pub struct Foo { pub v: u64 }
impl Foo {
    pub fn pay(self) -> u64 {
        let a = self.v;
        let b = a + 1;
        b
    }
}
";
    let main = "module main
import lib;

fn pay(a: u64) -> u64 requires { a < 9 } ensures |r| { r == a + 1 } {
    let x = a;
    x = a + 1;
    x
}
";
    let folder = Folder::new(&[("lib.ax", lib), ("main.ax", main)]);
    let (code, out) = folder.axiom("fix main.ax --write");
    assert_eq!(code, Some(0), "{out}");
    assert_eq!(folder.read("main.ax"), main.replace("let x", "let mut x"));
}

/// The text that the MCP tool `name` returns for the folder `root`.
fn mcp_write(name: &str, root: &Path) -> String {
    mcp_text(name, json!({"root": root, "write": true}))
}

/// The text that the MCP tool `name` returns.
fn mcp_text(name: &str, arguments: serde_json::Value) -> String {
    let params = json!({"name": name, "arguments": arguments});
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params});
    let reply = handle_mcp_message(&mut McpState::default(), &request.to_string()).unwrap();
    let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
    reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned()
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

#[test]
fn vector_bounds_advice_is_a_valid_precondition() {
    let src = "module m\nfn get(v: Vec<u64>, i: u64) -> u64 ensures |r| { r >= 0 } { v[i] }\n";
    let folder = Folder::new(&[("m.ax", src)]);
    let (code, report) = folder.axiom("check m.ax --json");
    assert_eq!(code, Some(2), "{report}");
    assert!(
        report.contains("ensure 0 <= i && i < v.len() before indexing"),
        "{report}"
    );
    let (code, out) = folder.axiom("fix m.ax --write");
    assert_eq!(code, Some(0), "{out}");
    let fixed = folder.read("m.ax");
    assert!(fixed.contains("(0 <= i) && (i < v.len())"), "{fixed}");
    assert!(folder.checks("m.ax"));
}
