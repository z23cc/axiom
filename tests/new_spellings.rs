//! Every tool that writes Axiom code writes only new spellings.

use crate::support::process;
use axiom::ai::syntax_fix::respell;
use axiom::autofix::auto_fix_source;
use axiom::bindgen::bindgen_c_header;
use axiom::diff_fuzz::generate_stress_program;
use axiom::infer_specs::infer_specs_source;
use axiom::migrate::migrate_to_axiom;
use axiom::ownership_fuzz::generate_ownership_program;
use std::process::Command;

/// Panics if `code` has an old spelling. A module line is added to a part of a program.
fn assert_new(what: &str, code: &str) {
    let text = if code.contains("module ") {
        code.to_string()
    } else {
        format!("module part\n{code}")
    };
    let mut new = respell(&text).unwrap_or_else(|e| panic!("{what}: {e:?}\n{text}"));
    // `w[1]` in a closure, where the type of `w` is not known, could be a read of a map.
    if !text.contains("Map") {
        new.left.retain(|left| left.code != "SYNTAX_MAP_GET");
    }
    assert!(
        new.applied.is_empty() && new.left.is_empty(),
        "{what}: {:?} {:?}\n{text}",
        new.applied,
        new.left
    );
}

#[test]
fn fuzzers_write_new_spellings() {
    for idx in 0..64 {
        let (family, code) = generate_stress_program(idx, 7 + idx as u64);
        assert_new(family, &code);
        let (family, code) = generate_ownership_program(idx, 7 + idx as u64);
        assert_new(family, &code);
    }
}

#[test]
fn migrated_programs_have_new_spellings() {
    let python = "def f(n: int, m: int) -> int:
    s = 0
    for i in range(n):
        s = s + i * i
        s += 2
        s = s - 1 - 2
    while s < m:
        s *= (s + 1)
    a, b = s, n
    return a + b

def g(x: str) -> bool:
    return not (x == 'a')
";
    let go = "package calc
import \"fmt\"
func tri(n uint64) uint64 {
    acc := uint64(0)
    for i := uint64(0); i < n; i++ {
        acc = acc + i
        acc -= 1
        acc ^= 3
    }
    fmt.Println(acc)
    return acc
}
";
    let rust = "fn f(a: i64, b: i64) -> i64 {
    let mut x = a / b;
    let y: i64 = a % b;
    x += y;
    while x > 3 { x /= 2; }
    for i in 0..5 { x += i; }
    if x == 1 { 4 } else { x }
}
";
    for (lang, source) in [("python", python), ("go", go), ("rust", rust)] {
        let report = migrate_to_axiom(source, lang).unwrap();
        assert!(report.fully_clean, "{}", report.axiom_source);
        assert_new(lang, &report.axiom_source);
    }
    let text = migrate_to_axiom(python, "python").unwrap().axiom_source;
    for line in [
        "s += 2;",
        "s = (s - 1 - 2);",
        "s *= (s + 1);",
        "\n    (a + b)\n}",
    ] {
        assert!(text.contains(line), "no `{line}`:\n{text}");
    }
}

#[test]
fn a_new_package_has_new_spellings() {
    let dir = tempfile::tempdir().unwrap();
    let axiom = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
        command.args(args);
        let (status, out, err) = process::run(command, dir.path());
        assert!(status.success(), "{args:?}: {status}\n{out}{err}");
        out
    };
    axiom(&["init", "demo"]);
    let out = axiom(&["check", "demo"]);
    assert!(!out.contains("Old Syntax"), "{out}");
}

#[test]
fn bindings_and_the_primer_have_new_spellings() {
    let header = "typedef struct db db;
#define LIMIT 7
db* db_open(const char* path);
void db_close(db* d);
void db_reset(db* d);
int db_exec(db* d, unsigned long n);
";
    let report = bindgen_c_header(header, "db").unwrap();
    assert!(report.tier0_verified);
    assert_new("bindgen", &report.axiom_source);
    // `axiom primer` prints this file.
    let primer = include_str!("../docs/primer.md");
    let example = primer.split("```axiom\n").nth(1).unwrap();
    assert_new("primer", example.split("```").next().unwrap());
}

/// The same program with `v.get(i)` and with `v[i]` gets the same clauses.
#[test]
fn inference_reads_and_writes_new_spellings() {
    let scan = "pure module scans
fn argmax(v: Vec<u64>, k: u64) -> u64
    requires { k < v.len() }
    ensures |r| { r < v.len(), v[r] >= v[k] }
{
    let mut best: u64 = 0;
    let mut i: u64 = 1;
    while i < v.len() decreases { v.len() - i } {
        if v[i] > v[best] { best = i; }
        i += 1;
    }
    best
}
";
    let partition = "pure module search
fn lower(v: Vec<u64>, ids: Vec<u64>, key: u64) -> u64
    requires {
        (0..ids.len()).all(|k| ids[k] < v.len()),
        (1..ids.len()).all(|k| v[ids[k - 1]] <= v[ids[k]])
    }
    ensures |r| {
        r <= ids.len(),
        (0..ids.len()).all(|k| k >= r || v[ids[k]] < key),
        (0..ids.len()).all(|k| k < r || v[ids[k]] >= key)
    }
{
    let mut lo: u64 = 0;
    let mut hi = ids.len();
    while lo < hi decreases { hi - lo } {
        let mid = lo + (hi - lo) / 2;
        if v[ids[mid]] < key { lo = mid + 1; } else { hi = mid; }
    }
    lo
}
";
    for (name, new, old) in [
        (
            "scan",
            scan,
            scan.replace("v[i] > v[best]", "v.get(i) > v.get(best)"),
        ),
        (
            "partition",
            partition,
            partition.replace("v[ids[mid]]", "v.get(ids.get(mid))"),
        ),
    ] {
        let report = infer_specs_source(new).unwrap();
        assert_eq!(report.proven_after, 1, "{name}");
        assert_new(name, &report.annotated_source);
        let clauses = |source| -> Vec<String> {
            let report = infer_specs_source(source).unwrap();
            report.inferred.into_iter().map(|c| c.clause).collect()
        };
        assert_eq!(clauses(new), clauses(&old), "{name}");
    }
}

#[test]
fn repairs_write_new_spellings() {
    let source = "module repairs
struct Account { balance: u64 }
fn pay(mut a: Account, n: u64) -> u64
    ensures |r| { r <= old(a.balance) }
{
    a.balance -= n;
    a.balance
}
fn read(v: Vec<u64>, i: u64) -> u64
    ensures |r| { r == v[i] }
{ v[i] }
fn log() { Console.print(\"x\"); }
fn put(v: Vec<u64>) { v.push(1); }
fn larger(a: u64, b: u64) -> u64
    ensures |r| { r >= a, r >= b, r == a || r == b }
{ ?body }
";
    let report = auto_fix_source(source).unwrap();
    assert!(report.applied_fixes.len() > 2, "{:?}", report.applied_fixes);
    assert_new("fix", &report.fixed_source);
}
