//! `axiom fix --visibility`, and the rule that it prepares sources for.
use crate::support;
use crate::temp::{TempPath, temp_folder};
use axiom::ai::visibility_fix::{FileFix, plan};
use axiom::check::check_module;
use axiom::frontend::namespaces::VisibilityRule::{self, Mixed, PrivateByDefault};
use axiom::workspace::Sources;
use std::fs;
use std::path::Path;

const LIB: &str = "module lib
// No `pub` yet: everything is public.
fn start() -> u64 { helper() }
fn helper() -> u64 { 3 }
#[repr(C)]
struct Pair { left: u64, right: u64 }
struct Gate { open: bool, priv key: u64, count: u64 }
impl Gate {
    fn make(key: u64) -> Gate { new Gate { open: true, key, count: 2 } }
    pub fn is_open(self) -> bool { self.open }
    pub fn unused(self) -> u64 { self.key }
    priv fn hidden(self) -> u64 { self.key }
}
trait Size { fn size(self) -> u64; }
impl Size for Gate { fn size(self) -> u64 { self.count } }
@server table Rows { id: u64, n: u64 }
enum Shape { Dot, Line { length: u64 } }
type Small = u64 where self < 10;
effect Log { fn note(x: u64) -> u64; }
fn keep<T>(x: T) -> T { x }
struct Box<T> { inner: T }
fn boxed<T>(x: T) -> Box<T> { new Box<T> { inner: x } }
priv fn own() -> u64 { 1 }
fn line() -> Shape { new Shape.Line { length: 4 } }
";

const MAIN: &str = "module main
import lib;
import lib as l;
fn guarded(g: Gate) -> u64
    requires { g.is_open() }
{ 1 }
fn open<T>(x: T) -> T { let b = boxed(x); b.inner }
fn small(x: Small) -> u64 { x }
fn sizes(s: l::Shape) -> u64 { match s { l::Shape.Dot => 0, l::Shape.Line as line => line.length } }
fn main() -> u64 uses { Rows } {
    let p = new l::Pair { left: 1, right: 2 };
    let g = Gate.make(7);
    let n = Rows.insert(5, 6);
    l::start() +% p.left +% keep(g.size()) +% guarded(g) +% open(10) +% small(1)
        +% sizes(line()) +% Rows[0].n
}
";

fn folder(files: &[(&str, &str)]) -> TempPath {
    let root = temp_folder();
    support::write_files(&root, files);
    root
}

fn fixed(root: &Path, rule: VisibilityRule, name: &str) -> FileFix {
    let plan = plan(root, rule).unwrap();
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    let mut files = plan.files.into_iter();
    files.find(|f| f.path.ends_with(name)).unwrap()
}

fn names(list: &[(usize, String)]) -> Vec<&str> {
    list.iter().map(|(_, name)| name.as_str()).collect()
}

/// The codes of the errors of `root/main.ax` by `rule`.
fn errors(root: &Path, rule: VisibilityRule) -> Vec<(String, String)> {
    let sources = Sources::disk().by(rule);
    let ws = sources.load(&root.join("main.ax")).unwrap();
    let errors = check_module(&ws.merged).diagnostics.into_iter();
    errors
        .filter(|d| d.severity == "ERROR")
        .map(|d| (d.code, d.message))
        .collect()
}

#[test]
fn each_use_by_another_module_gets_pub_at_once() {
    let root = folder(&[("lib.ax", LIB), ("main.ax", MAIN)]);
    assert_eq!(errors(&root, Mixed), []);
    let fix = fixed(&root, Mixed, "lib.ax");
    let added = [
        "start",
        "Pair",
        "Pair.left",
        "Pair.right",
        "Gate",
        "Gate.make",
        "Rows",
        "Shape",
        "Small",
        "keep",
        "Box.inner",
        "boxed",
        "line",
    ];
    assert_eq!(names(&fix.added), added);
    // `is_open` is in a contract only. `own` is private without its word, but `key` is not.
    assert_eq!(names(&fix.removed), ["Gate.unused", "own"]);
    assert_eq!(names(&fix.kept), ["Gate.key", "Gate.hidden"]);
    assert!(fix.new.contains("#[repr(C)]\npub struct Pair { pub left"));
    assert!(fix.new.contains("pub @server table Rows { id: u64"));
    assert!(fix.new.contains("impl Size for Gate { fn size"));
    assert!(fix.new.contains("    fn unused(self)"));
    assert_eq!(fixed(&root, Mixed, "main.ax").new, MAIN);

    let run = |command: &[&str]| {
        let mut axiom = std::process::Command::new(env!("CARGO_BIN_EXE_axiom"));
        axiom.args(command);
        let (status, out, err) = support::process::run(axiom, &root);
        (status.code(), format!("{out}{err}"))
    };
    let (_, before) = run(&["run", "main.ax"]);
    assert!(before.contains("=> 28"), "{before}");
    let (code, out) = run(&["fix", ".", "--visibility"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(
        out.contains("13 `pub` added, 2 word(s) removed in 1 of 2"),
        "{out}"
    );
    assert_eq!(fs::read_to_string(root.join("lib.ax")).unwrap(), LIB);
    run(&["fix", ".", "--visibility", "--write"]);
    assert_eq!(fs::read_to_string(root.join("lib.ax")).unwrap(), fix.new);
    assert_eq!(run(&["run", "main.ax"]).1, before);

    // With the new rule nothing is missing, and the last `priv`s go.
    assert_eq!(errors(&root, PrivateByDefault), []);
    let last = fixed(&root, PrivateByDefault, "lib.ax");
    assert_eq!(names(&last.added), [""; 0]);
    assert_eq!(names(&last.removed), ["Gate.key", "Gate.hidden"]);
    assert!(!last.new.contains("priv "));
    fs::write(root.join("lib.ax"), &last.new).unwrap();
    assert_eq!(errors(&root, PrivateByDefault), []);
    assert_eq!(fixed(&root, PrivateByDefault, "lib.ax").new, last.new);
}

#[test]
fn with_the_new_rule_only_pub_is_public() {
    let lib = "module lib
pub struct S { pub a: u64, b: u64 }
impl S {
    pub fn make() -> S { new S { a: 1, b: 2 } }
    fn inner(self) -> u64 { self.b }
}
pub enum E { One { n: u64 } }
trait Show { fn show(self) -> u64; }
impl Show for S { fn show(self) -> u64 { self.inner() } }
pub fn one() -> E { new E.One { n: 1 } }
pub @server table T { id: u64 }
fn hidden() -> u64 { 1 }
";
    let main = |body: &str| format!("module main\nimport lib;\nfn main() -> u64 {{ {body} }}\n");
    let of = |rule, lib: &str, body: &str| {
        let root = folder(&[("lib.ax", lib), ("main.ax", &main(body))]);
        let errors = errors(&root, rule);
        errors.into_iter().map(|(code, _)| code).collect::<Vec<_>>()
    };
    let public = "let s = S.make(); let n = match one() { E.One as e => e.n }; s.a + s.show() + n";
    assert_eq!(of(PrivateByDefault, lib, public), [""; 0]);
    for (body, code) in [
        ("S.make().b", "PRIVATE_FIELD_ACCESS"),
        ("let s = new S { a: 1, b: 2 }; s.a", "PRIVATE_FIELD_ACCESS"),
        ("S.make().inner()", "PRIVATE_SYMBOL_ACCESS"),
        ("lib::hidden()", "PRIVATE_SYMBOL_ACCESS"),
        ("hidden()", "PRIVATE_SYMBOL_ACCESS"),
    ] {
        assert!(
            of(PrivateByDefault, lib, body).contains(&code.to_string()),
            "{body}"
        );
    }
    // A module without any `pub`, and a member without a word, are what differs.
    let plain = "module lib\nfn hidden() -> u64 { 1 }\n";
    assert_eq!(of(Mixed, plain, "hidden()"), [""; 0]);
    assert_eq!(
        of(PrivateByDefault, plain, "hidden()"),
        ["PRIVATE_SYMBOL_ACCESS"]
    );
    assert_eq!(of(Mixed, lib, "S.make().b + S.make().inner()"), [""; 0]);
}

#[test]
fn uses_outside_of_the_programs_are_kept_or_named() {
    let root = folder(&[
        // A package without `main` is for programs elsewhere.
        (
            "pack/axiom.toml",
            "[package]\nname = \"pack\"\nentry = \"pack.ax\"\n",
        ),
        (
            "pack/pack.ax",
            "module pack\npub struct P { n: u64 }\nimpl P { pub fn get(self) -> u64 { self.n } }\nfn own() -> u64 { 1 }\n",
        ),
        (
            "api.ax",
            "module api\nstruct In { n: u64 }\nfn call(x: In) -> u64 { x.n }\nfn other() -> u64 { 1 }\n",
        ),
        (
            "build.sh",
            "axiom build \"$src/api.ax\" \\\n  --emit shared --export call -o lib\n",
        ),
        (
            "alone.ax",
            "module alone\npub struct Q { pub n: u64 }\nfn f(q: Q) -> u64 { q.n }\n",
        ),
        (
            "used.ax",
            "module used\nstruct U { n: u64 }\nfn a() -> u64 { 1 }\nfn b() -> u64 { 2 }\n",
        ),
        (
            "wrong.ax",
            "module wrong\nimport used;\nimport shut;\nfn main() -> u64 { a() + shut::hidden() }\n",
        ),
        (
            "shut.ax",
            "module shut\npub fn open() -> u64 { 1 }\nfn hidden() -> u64 { 2 }\n",
        ),
        (
            "copied.ax",
            "module copied\nfn a() -> u64 { 1 }\nfn b() -> u64 { 2 }\n",
        ),
        (
            "tests/app.ax.in",
            "module app\nimport copied;\nfn main() -> u64 { a() }\n",
        ),
    ]);
    let plan = plan(&root, Mixed).unwrap();
    let of = |name: &str| plan.files.iter().find(|f| f.path.ends_with(name)).unwrap();
    assert_eq!(names(&of("pack.ax").added), ["P.n"]);
    assert_eq!(names(&of("pack.ax").unsure), ["P.n"]);
    assert_eq!(names(&of("pack.ax").removed), [""; 0]);
    assert_eq!(names(&of("api.ax").added), ["In.n", "call"]);
    assert_eq!(of("alone.ax").old, of("alone.ax").new);
    assert!(plan.no_user.len() == 1 && plan.no_user[0].ends_with("alone.ax"));
    // Nobody knows all that a program with an error would use.
    assert_eq!(names(&of("used.ax").added), ["U", "U.n", "a", "b"]);
    // A script copies a template to the modules that it imports.
    assert_eq!(names(&of("copied.ax").added), ["a", "b"]);
    // But a use that is an error today publishes nothing.
    assert_eq!(of("shut.ax").old, of("shut.ax").new);
    assert_eq!(plan.problems.len(), 1);
    assert!(plan.problems[0].0.ends_with("wrong.ax"));
}
