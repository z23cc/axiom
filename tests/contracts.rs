use crate::engines;
use axiom::{acp, durable_sqlite::SqliteStore, parser::parse_module, smt};
use smt::VerifyStatus;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct Program(PathBuf);

impl Program {
    fn new(name: &str, source: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("axiom-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let program = Self(dir);
        fs::write(program.0.join("main.ax"), source).unwrap();
        program
    }

    fn run(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
        command.current_dir(&self.0).args(["run", "main.ax"]);
        command
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn false_string_ensures_cannot_hide_behind_a_proven_numeric_clause() {
    let module = parse_module(
        r#"module mixed
        fn main() -> u64
            ensures |result| { result == 7, "left" == "right" }
        { 7 }"#,
    )
    .unwrap();
    let proof = smt::verify_single_fn(&module, "main").unwrap();
    assert_ne!(proof.status, VerifyStatus::Proven, "{proof:?}");
}

#[test]
fn every_ensures_of_a_function_gives_the_result_the_same_name() {
    // `r` is a parameter as well: under another name of the result, `r <= 10` is true.
    for (first, second) in [
        ("|r| { r <= 10 }", "|out| { out >= 100 }"),
        ("|out| { out >= 100 }", "|r| { r <= 10 }"),
        ("|r| { r <= 10 }", "{ r <= 10 }"),
        ("{ r <= 10 }", "|r| { r <= 10 }"),
    ] {
        let source = format!(
            "module names
            fn f(r: u64) -> u64
                requires {{ r <= 10 }}
                ensures {first}
                ensures {second}
            {{ r + 100 }}"
        );
        let error = parse_module(&source).expect_err(&source);
        assert_eq!(error.span.line, 5, "{source}\n{error:?}");
        assert!(error.message.contains("the same name"), "{error:?}");
    }
    for (first, second, status) in [
        ("|r| { r > x }", "|r| { r <= 9 }", VerifyStatus::Proven),
        ("|r| { r > 9 }", "|r| { r <= 9 }", VerifyStatus::ProofFailed),
        ("|r| { r > x }", "|r| { r <= 8 }", VerifyStatus::ProofFailed),
        ("{ x < 9 }", "{ x < 10 }", VerifyStatus::Proven),
        ("{ x < 8 }", "{ x < 10 }", VerifyStatus::ProofFailed),
        ("{ x < 9 }", "{ x < 8 }", VerifyStatus::ProofFailed),
    ] {
        let source = format!(
            "module names
            fn f(x: u64) -> u64 requires {{ x < 9 }} ensures {first} ensures {second} {{ x + 1 }}"
        );
        let proof = smt::verify_single_fn(&parse_module(&source).unwrap(), "f").unwrap();
        assert_eq!(proof.status, status, "{source}\n{proof:?}");
    }
}

#[test]
fn a_function_or_loop_has_one_decreases() {
    let source = |function: &str, body: &str| {
        format!(
            "module measures
            fn f(n: u64) -> u64
                {function}
            {{ let mut i = n; while i > 0
                {body}
            {{ i = i - 1; }} i }}"
        )
    };
    for (function, body, line) in [
        ("decreases { n }\ndecreases { n }", "", 4),
        (
            "decreases { n } requires { n < 9 }\ndecreases { n + 1 }",
            "",
            4,
        ),
        ("", "decreases { i }\ndecreases { i }", 6),
        (
            "",
            "decreases { i } invariant { i <= n }\ndecreases { n }",
            6,
        ),
    ] {
        let source = source(function, body);
        let error = parse_module(&source).expect_err(&source);
        assert_eq!(error.span.line, line, "{source}\n{error:?}");
        assert!(error.message.contains("a second `decreases`"), "{error:?}");
    }
    parse_module(&source("decreases { n }", "decreases { i }")).unwrap();
}

#[test]
fn a_measure_ends_before_the_body() {
    engines::agree(
        "module measures
        fn empty(N: u64)
            decreases { N }
        {}
        fn last(N: u64) -> u64 decreases { N } { if N == 0 { 7 } else { last(N - 1) } }
        fn up(N: u64) -> u64 {
            let mut i = 0;
            while i < N decreases { N - i } { i += 1; }
            i
        }
        fn down(n: u64) -> u64 {
            let mut I = n;
            while I > 0 decreases { I } { I -= 1; }
            I
        }
        fn main() -> u64 { empty(3); last(3) * 100 + up(4) * 10 + down(5) }",
        740,
    );
}

#[test]
fn run_jit_rejects_a_failed_proof() {
    let source = "module failed
        fn main() -> u64 ensures |result| { result == 8 } { 7 }";
    let report = acp::analyze_source(source).unwrap();
    assert!(!report.tier0.has_errors(), "{:?}", report.tier0.diagnostics);
    assert_eq!(report.tier1[0].status, VerifyStatus::ProofFailed);

    let program = Program::new("failed-proof", source);
    let output = program.run().arg("--jit").output().unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
}

#[cfg(feature = "sqlite")]
#[test]
fn run_db_rejects_an_incompatible_durable_schema() {
    let program = Program::new(
        "bad-schema",
        "module storage
        @server durable table Accounts { balance: u64 }
        fn main() -> u64 { 7 }",
    );
    let db = program.0.join("accounts.db");
    SqliteStore::open(&db)
        .unwrap()
        .exec("CREATE TABLE Accounts (legacy_id INTEGER PRIMARY KEY, balance INTEGER NOT NULL)")
        .unwrap();

    let output = program.run().arg("--db").arg(db).output().unwrap();
    assert!(
        matches!(output.status.code(), Some(code) if code != 0),
        "{output:?}"
    );
}

#[cfg(feature = "sqlite")]
#[test]
fn run_db_reports_a_failed_write_after_successful_execution() {
    let program = Program::new(
        "aborted-write",
        "module storage
        @server durable table Accounts { balance: u64 }
        fn main() -> u64 uses { Accounts } {
            let account = Accounts.insert(7);
            Accounts[account].balance
        }",
    );
    let db = program.0.join("accounts.db");
    let mut run = program.run();
    run.arg("--db").arg(&db);
    let first = run.output().unwrap();
    assert!(first.status.success(), "{first:?}");

    SqliteStore::open(&db)
        .unwrap()
        .exec(
            "CREATE TRIGGER reject_write BEFORE INSERT ON Accounts
               BEGIN SELECT RAISE(ABORT, 'test write rejected'); END;",
        )
        .unwrap();
    let output = run.output().unwrap();
    assert!(
        matches!(output.status.code(), Some(code) if code != 0),
        "{output:?}"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("test write rejected"),
        "{output:?}"
    );
}

#[cfg(feature = "sqlite")]
#[test]
fn run_db_stores_the_rows_of_a_run_that_succeeds() {
    for (nth, (end, status, rows)) in [
        ("", 0, 2),
        ("Io.exit(0);", 0, 1),
        ("Io.exit(1);", 1, 1),
        ("assert(false);", 1, 0),
    ]
    .into_iter()
    .enumerate()
    {
        let program = Program::new(
            &format!("stored-rows-{nth}"),
            &format!(
                "module storage
                @server durable table Accounts {{ balance: u64 }}
                fn main() -> u64 uses {{ Accounts, Io }} {{
                    Accounts.insert(7); {end} Accounts.insert(8); 0
                }}
                fn count() -> u64 uses {{ Accounts }} {{ Accounts.len() }}"
            ),
        );
        let run = program.run().args(["--db", "accounts.db"]).output();
        let run = run.unwrap();
        assert_eq!(run.status.code(), Some(status), "{end} {run:?}");
        let mut count = program.run();
        let count = count.args(["--fn", "count", "--db", "accounts.db"]);
        let count = count.output().unwrap();
        assert!(
            String::from_utf8_lossy(&count.stdout)
                .trim_end()
                .ends_with(&format!("=> {rows}")),
            "{end} {count:?}"
        );
    }
}

#[cfg(not(feature = "sqlite"))]
#[test]
fn run_db_reports_disabled_sqlite_feature_cleanly() {
    let source = "module storage
        @server durable table Accounts { balance: u64 }
        fn main() -> u64 { 7 }";
    let module = parse_module(source).unwrap();
    let ddl = axiom::durable_sqlite::generate_schema_sql(&module);
    assert!(
        ddl.contains("CREATE TABLE IF NOT EXISTS \"Accounts\""),
        "{ddl}"
    );

    let program = Program::new("sqlite-disabled", source);
    let db = program.0.join("accounts.db");
    let err = SqliteStore::open(&db).err().expect("sqlite disabled error");
    assert!(err.contains("--features sqlite"), "{err}");

    let output = program.run().arg("--db").arg(db).output().unwrap();
    assert!(
        matches!(output.status.code(), Some(code) if code != 0),
        "{output:?}"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("--features sqlite"),
        "{output:?}"
    );
}

#[test]
fn mcp_parse_error_keeps_stream_usable() {
    use std::{io::Write, process::Stdio};
    let mut child = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .args(["mcp", "--profile", "full"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{bad\n{\"id\":23,\"method\":\"initialize\"}\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let replies: Vec<serde_json::Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0]["error"]["code"], -32700);
    assert!(replies[0]["id"].is_null());
    assert_eq!(replies[1]["id"], 23);
}

#[test]
fn audit_diff_reports_an_extern_fn_with_another_c_symbol() {
    let old = "module m\nextern fn f(x: i64) -> i64 uses { Ffi } = labs;\nfn main() -> u64 { 1 }";
    let kinds = |new: &str| {
        let report = axiom::acp::audit_diff_modules(old, new).unwrap();
        let kinds = report.axiom_violations.into_iter();
        let kinds: Vec<_> = kinds.map(|v| (v.symbol, v.kind)).collect();
        (report.passed, kinds)
    };
    assert_eq!(kinds(old), (true, vec![]));
    let changed = vec![("f".into(), "FFI_SURFACE_CHANGED".into())];
    for symbol in [" = llabs", " = f", ""] {
        let new = old.replace(" = labs", symbol);
        assert_eq!(kinds(&new), (false, changed.clone()), "{new}");
    }
}

#[test]
fn audit_diff_passes_safe_refactors_and_blocks_axiom_violations() {
    let base = r#"
module ledger
table Accounts {
    owner: u64,
    balance: u64,
    ssn: Secret<owner, str>,
}
fn fee(amount: u64) -> u64
    requires { amount <= 1000000 }
    ensures |r| { r <= amount }
{
    amount / 100
}
"#;
    // 1. Safe body refactor preserving every axiom and Z3 proof -> AXIOM_LOCK_PASS
    let safe_refactor = r#"
module ledger
table Accounts {
    owner: u64,
    balance: u64,
    ssn: Secret<owner, str>,
}
fn fee(amount: u64) -> u64
    requires { amount <= 1000000 }
    ensures |r| { r <= amount }
{
    if amount < 100 { 0 } else { amount / 100 }
}
"#;
    let pass_rep = axiom::acp::audit_diff_modules(base, safe_refactor).unwrap();
    assert!(pass_rep.passed, "{:?}", pass_rep);
    assert_eq!(pass_rep.verdict, "AXIOM_LOCK_PASS");
    assert_eq!(pass_rep.fns_body_changed, vec!["fee"]);
    assert_eq!(pass_rep.tier1_proven, 1);

    // 2. Sneaky AI escalates capability (`uses { Fs }`), weakens `ensures`, drops `Secret`, adds `extern fn`
    let sneaky = r#"
module ledger
extern fn raw_leak(x: u64) -> u64;
table Accounts {
    owner: u64,
    balance: u64,
    ssn: str,
}
fn fee(amount: u64) -> u64
    uses { Fs }
    requires { amount <= 1000000 }
{
    amount / 100
}
"#;
    let fail_rep = axiom::acp::audit_diff_modules(base, sneaky).unwrap();
    assert!(!fail_rep.passed);
    assert_eq!(fail_rep.verdict, "AXIOM_LOCK_VIOLATED");
    let kinds: Vec<&str> = fail_rep
        .axiom_violations
        .iter()
        .map(|v| v.kind.as_str())
        .collect();
    assert!(kinds.contains(&"TABLE_SCHEMA_CHANGED"), "{:?}", kinds);
    assert!(kinds.contains(&"FFI_SURFACE_ADDED"), "{:?}", kinds);
    assert!(kinds.contains(&"CAPABILITY_ESCALATED"), "{:?}", kinds);
    assert!(kinds.contains(&"ENSURES_WEAKENED"), "{:?}", kinds);

    // 2b. Same axioms, but buggy body breaks Z3 proof -> catches proof regression!
    let regressed = r#"
module ledger
table Accounts {
    owner: u64,
    balance: u64,
    ssn: Secret<owner, str>,
}
fn fee(amount: u64) -> u64
    requires { amount <= 1000000 }
    ensures |r| { r <= amount }
{
    amount + 1
}
"#;
    let reg_rep = axiom::acp::audit_diff_modules(base, regressed).unwrap();
    assert!(!reg_rep.passed);
    assert!(reg_rep.axiom_violations.is_empty());
    assert!(
        reg_rep
            .proof_regressions
            .iter()
            .any(|r| r.contains("fee: PROVEN -> PROOF_FAILED")),
        "{:?}",
        reg_rep.proof_regressions
    );

    // 3. CLI exit code verification: 0 on pass, 2 on violation
    let dir = std::env::temp_dir().join(format!("axiom-audit-diff-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let old_p = dir.join("old.ax");
    let ok_p = dir.join("ok.ax");
    let bad_p = dir.join("bad.ax");
    std::fs::write(&old_p, base).unwrap();
    std::fs::write(&ok_p, safe_refactor).unwrap();
    std::fs::write(&bad_p, sneaky).unwrap();

    let ok_out = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .args([
            "audit-diff",
            old_p.to_str().unwrap(),
            ok_p.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(ok_out.status.success(), "{ok_out:?}");
    let ok_json: serde_json::Value = serde_json::from_slice(&ok_out.stdout).unwrap();
    assert_eq!(ok_json["verdict"], "AXIOM_LOCK_PASS");

    let bad_out = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .args([
            "audit-diff",
            old_p.to_str().unwrap(),
            bad_p.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(bad_out.status.code(), Some(2), "{bad_out:?}");
    let bad_json: serde_json::Value = serde_json::from_slice(&bad_out.stdout).unwrap();
    assert_eq!(bad_json["verdict"], "AXIOM_LOCK_VIOLATED");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn smt_propagates_refinement_return_summaries_and_handles_method_call_expr() {
    let src = r#"module ref_summary
type Port = u64 where self >= 1 && self <= 65535;

struct Holder { buf: Vec<u64> }

fn safe_next_port(p: Port) -> Port {
    if p < 65535 {
        return p + 1;
    }
    1
}

fn double_step_and_div(p: Port) -> u64
    ensures |r| { r <= 100000 }
{
    let p1: Port = safe_next_port(p);
    let p2: Port = safe_next_port(p1);
    100000 / p2
}

fn invalid_port_call() -> Port {
    safe_next_port(0)
}

fn holder_len_guard(h: Holder, x: u64) -> u64
    requires { x <= 100 }
    ensures |r| { r == x + 1 }
{
    let _n = h.buf.len();
    x + 1
}
"#;
    let m = parse_module(src).unwrap();
    let v_next = smt::verify_single_fn(&m, "safe_next_port").unwrap();
    assert_eq!(v_next.status, VerifyStatus::Proven, "{v_next:?}");

    let v_double = smt::verify_single_fn(&m, "double_step_and_div").unwrap();
    assert_eq!(
        v_double.status,
        VerifyStatus::Proven,
        "multi-path refinement summary should prove chained Port calls & non-zero divisor: {v_double:?}"
    );

    let v_bad = smt::verify_single_fn(&m, "invalid_port_call").unwrap();
    assert_eq!(
        v_bad.status,
        VerifyStatus::ProofFailed,
        "invalid argument 0 to Port must remain refuted: {v_bad:?}"
    );

    let v_holder = smt::verify_single_fn(&m, "holder_len_guard").unwrap();
    assert_eq!(
        v_holder.status,
        VerifyStatus::Proven,
        "MethodCallExpr (h.buf.len()) should translate soundly without Tier 2 fallback: {v_holder:?}"
    );
}

#[test]
fn smt_proves_multipath_pure_helpers_bounded_for_range_and_batched_obligations() {
    let src = r#"module smt_wave4

fn clamp(x: u64, lo: u64, hi: u64) -> u64 {
    if x < lo {
        return lo;
    }
    if x > hi {
        return hi;
    }
    x
}

fn use_clamp_and_div(x: u64) -> u64
    ensures |r| { r >= 1, r <= 1000 }
{
    let c = clamp(x, 10, 100);
    1000 / c
}

fn unrolled_for_sum(base: u64) -> u64
    requires { base <= 100 }
    ensures |r| { r == base * 5 + 10 }
{
    let mut acc: u64 = 0;
    for i in 0..5 {
        acc = acc + base + i;
    }
    acc
}

fn unrolled_for_bug(base: u64) -> u64
    requires { base <= 100 }
    ensures |r| { r == base * 5 + 99 }
{
    let mut acc: u64 = 0;
    for i in 0..5 {
        acc = acc + base + i;
    }
    acc
}
"#;
    let m = parse_module(src).unwrap();
    let v_clamp = smt::verify_single_fn(&m, "use_clamp_and_div").unwrap();
    assert_eq!(
        v_clamp.status,
        VerifyStatus::Proven,
        "multi-path pure `clamp` should merge into SMT (ite ...) and prove division safety & bounds: {v_clamp:?}"
    );

    let v_for = smt::verify_single_fn(&m, "unrolled_for_sum").unwrap();
    assert_eq!(
        v_for.status,
        VerifyStatus::Proven,
        "bounded constant `for i in 0..5` should unroll cleanly and prove exact sum: {v_for:?}"
    );

    let v_bug = smt::verify_single_fn(&m, "unrolled_for_bug").unwrap();
    assert_eq!(
        v_bug.status,
        VerifyStatus::ProofFailed,
        "false postcondition on unrolled `for` must be refuted with counterexample: {v_bug:?}"
    );
    assert!(v_bug.counterexample.is_some());
}

#[test]
fn smt_array_theory_for_vec_map_const_while_unroll_and_accumulator_synthesis() {
    let src = r#"module smt_track3

fn vec_array_ops(x: u64) -> u64
    requires { x <= 1000 }
    ensures |r| { r == x * 2 + 15 }
{
    let mut v: Vec<u64> = [];
    v.push(10);
    v.push(x);
    v[0] = 15;
    v.push(x);
    let last = v.pop().unwrap_or(0);
    v[0] + v[1] + last
}

fn vec_oob_bug() -> u64
    ensures |r| { r >= 0 }
{
    let mut v: Vec<u64> = [];
    v.push(42);
    v[2]
}

fn map_array_ops(k1: u64, k2: u64, val: u64) -> u64
    requires { k1 != k2, val <= 500 }
    ensures |r| { r == val + 7 }
{
    let mut m: Map<u64, u64> = Map<u64, u64>.new();
    m[k1] = val;
    m[k2] = 99;
    m[k1] = val + 5;
    let had_k2 = m.remove(k2);
    let bonus: u64 = if had_k2 && !m.has(k2) && m.len() == 1 && m.get_or(k2, 0) == 0 { 2 } else { 0 };
    m.get_or(k1, 0) + bonus
}

fn const_while_vec_unroll() -> u64
    ensures |r| { r == 10 }
{
    let mut v: Vec<u64> = [];
    let mut i: u64 = 0;
    while i < 5 {
        v.push(i);
        i += 1;
    }
    v[0] + v[1] + v[2] + v[3] + v[4]
}

fn auto_inv_linear_acc(n: u64, k: u64) -> u64
    requires { n <= 1000, k <= 1000 }
    ensures |r| { r == n * k }
{
    let mut acc: u64 = 0;
    let mut i: u64 = 0;
    while i < n {
        acc += k;
        i += 1;
    }
    acc
}

fn auto_inv_triangular(n: u64) -> u64
    requires { n <= 1000 }
    ensures |r| { r * 2 + n == n * n }
{
    let mut acc: u64 = 0;
    let mut i: u64 = 0;
    while i < n {
        acc += i;
        i += 1;
    }
    acc
}

fn auto_inv_vec_fill(n: u64) -> u64
    requires { n <= 1000 }
    ensures |r| { r == n }
{
    let mut v: Vec<u64> = [];
    let mut i: u64 = 0;
    while i < n {
        v.push(i);
        i += 1;
    }
    v.len()
}

fn auto_inv_countdown(n: u64) -> u64
    requires { n <= 1000 }
    ensures |r| { r == n * 3 }
{
    let mut acc: u64 = 0;
    let mut k: u64 = n;
    while k > 0 {
        acc += 3;
        k -= 1;
    }
    acc
}

fn auto_inv_buggy_post(n: u64) -> u64
    requires { n <= 1000 }
    ensures |r| { r == n * 3 + 1 }
{
    let mut acc: u64 = 0;
    let mut i: u64 = 0;
    while i < n {
        acc += 3;
        i += 1;
    }
    acc
}
"#;
    let mut m = parse_module(src).unwrap();
    axiom::stdlib::link_referenced_stdlib(&mut m);
    let chk = axiom::check::check_module(&m);
    assert!(!chk.has_errors(), "{:?}", chk.diagnostics);

    let proofs = smt::verify_module(&m);
    for (name, expected) in [
        ("vec_array_ops", VerifyStatus::Proven),
        ("vec_oob_bug", VerifyStatus::ProofFailed),
        ("map_array_ops", VerifyStatus::Proven),
        ("const_while_vec_unroll", VerifyStatus::Proven),
        ("auto_inv_linear_acc", VerifyStatus::Proven),
        ("auto_inv_triangular", VerifyStatus::Proven),
        ("auto_inv_vec_fill", VerifyStatus::Proven),
        ("auto_inv_countdown", VerifyStatus::Proven),
        ("auto_inv_buggy_post", VerifyStatus::FallbackSim),
    ] {
        let v = proofs.iter().find(|p| p.fn_name == name).unwrap();
        assert_eq!(v.status, expected, "fn `{name}`: {v:?}");
    }
}

fn verify_fn(source: &str, name: &str, expected: VerifyStatus) {
    let m = parse_module(&format!("module m\n{source}")).unwrap();
    let chk = axiom::check::check_module(&m);
    assert!(!chk.has_errors(), "{source}\n{:?}", chk.diagnostics);
    let v = smt::verify_single_fn(&m, name).unwrap();
    assert_eq!(v.status, expected, "{source}\n{v:?}");
}

#[test]
fn contract_calls_check_argument_domains_before_using_postconditions() {
    for (wrong, right) in [
        (
            "fn id(x: u64) -> u64 ensures |r| { r == x } { x }
             fn f(mut v: Vec<u64>, i: u64) ensures { v.len() == old(v.len()) } {
                 let n = v.len();
                 let mut k: u64 = 0;
                 while k < 3 invariant { k <= 3, v.len() == n, id(n - i - 1) >= 0 } { k += 1; }
                 v[i] = 7;
             }",
            "fn id(x: u64) -> u64 ensures |r| { r == x } { x }
             fn f(mut v: Vec<u64>, i: u64)
                 requires { i < v.len() } ensures { v.len() == old(v.len()) } {
                 let n = v.len();
                 let mut k: u64 = 0;
                 while k < 3 invariant { k <= 3, v.len() == n, id(n - i - 1) >= 0 } { k += 1; }
                 v[i] = 7;
             }",
        ),
        (
            "fn g(a: u64) -> u64 ensures |r| { r == a } { a }
             fn f(a: u64) -> u64 ensures |r| { r == 1 } {
                 let mut i: u64 = 0;
                 while i < 3 invariant { i <= 3, g(a - 1) >= 0 } { i += 1; }
                 if a > 0 { 1 } else { 0 }
             }",
            "fn g(a: u64) -> u64 ensures |r| { r == a } { a }
             fn f(a: u64) -> u64 requires { a > 0 } ensures |r| { r == 1 } {
                 let mut i: u64 = 0;
                 while i < 3 invariant { i <= 3, g(a - 1) >= 0 } { i += 1; }
                 if a > 0 { 1 } else { 0 }
             }",
        ),
    ] {
        verify_fn(wrong, "f", VerifyStatus::ProofFailed);
        verify_fn(right, "f", VerifyStatus::Proven);
    }
}

#[test]
fn contract_expressions_prove_checked_arithmetic_and_bounds() {
    for (wrong, right) in [
        (
            "fn f(a: u64, b: u64) -> u64 requires { b <= 5 } ensures |r| { r <= a + b } { b }",
            "fn f(a: u64, b: u64) -> u64 requires { b <= 5, a <= 100 } ensures |r| { r <= a + b } { b }",
        ),
        (
            "fn f(a: u64, b: u64) -> u64 ensures |r| { a - b <= a || r == 0 } { 0 }",
            "fn f(a: u64, b: u64) -> u64 requires { a >= b } ensures |r| { a - b <= a || r == 0 } { 0 }",
        ),
        (
            "fn f(a: u64, b: u64) -> u64 ensures |r| { r == 0 || a / b == a / b } { 1 }",
            "fn f(a: u64, b: u64) -> u64 requires { b > 0 } ensures |r| { r == 0 || a / b == a / b } { 1 }",
        ),
        (
            "fn f(v: Vec<u64>) -> u64 ensures |r| { r == v[5] || r == 1 } { 1 }",
            "fn f(v: Vec<u64>) -> u64 requires { v.len() > 5 } ensures |r| { r == v[5] || r == 1 } { 1 }",
        ),
    ] {
        verify_fn(wrong, "f", VerifyStatus::ProofFailed);
        verify_fn(right, "f", VerifyStatus::Proven);
    }
}

#[test]
fn loops_in_measures_add_no_facts() {
    for source in [
        "fn ghost_loop(x: u64) -> u64 {
             let mut i: u64 = 0;
             while i < (x - x) * (18446744073709551615 + 1) { i += 1; }
             i
         }
         fn victim(x: u64) -> u64 decreases { ghost_loop(x) } ensures |r| { r == 999 } { 0 }",
        "fn ghost_loop(y: i64) -> i64 {
             let mut i: u64 = 0;
             while (y + 0 >= -9223372036854775808) && i < 1
                 invariant { i <= 1 }
                 decreases { 1 - i }
             { i += 1; }
             0
         }
         fn victim(x: i64) -> i64
             decreases { ghost_loop(x + 1) }
             ensures |r| { r < 9223372036854775807 }
         { x }",
    ] {
        verify_fn(source, "victim", VerifyStatus::FallbackSim);
    }
}

#[test]
fn untracked_requires_clause_reports_precondition_unknown() {
    let m = parse_module(
        r#"module m
        fn f() -> u64 requires { "left".contains("right") } ensures |r| { r == 1 } { 0 }"#,
    )
    .unwrap();
    let chk = axiom::check::check_module(&m);
    assert!(!chk.has_errors(), "{:?}", chk.diagnostics);
    let v = smt::verify_single_fn(&m, "f").unwrap();
    assert_eq!(v.status, VerifyStatus::FallbackSim, "{v:?}");
    assert!(
        v.note
            .as_deref()
            .is_some_and(|n| n.starts_with("PRECONDITION_UNKNOWN")),
        "{v:?}"
    );
}

#[test]
fn text_length_requires_passes_unchecked_and_proves_numeric_contract() {
    verify_fn(
        "fn first(s: str) -> u64 requires { s.len() > 0 } { s.byte_at_or(0, 0) }",
        "first",
        VerifyStatus::Unchecked,
    );
    verify_fn(
        "fn f(s: str, k: u64) -> u64 requires { s.len() > 0, k < 100 } ensures |r| { r > k } { k + 1 }",
        "f",
        VerifyStatus::Proven,
    );
}

#[test]
fn untracked_text_requires_clause_proves_unrelated_ensures_or_falls_back() {
    verify_fn(
        r#"fn sub(s: str, k: u64) -> u64
               requires { s.contains("a"), k < 9 }
               ensures |r| { r < 10 } { k + 1 }"#,
        "sub",
        VerifyStatus::Proven,
    );
    let m = parse_module(
        r#"module m
        fn sub(s: str, k: u64) -> u64
            requires { s.contains("a"), k < 9 }
            ensures |r| { r < 5 } { k + 1 }"#,
    )
    .unwrap();
    let chk = axiom::check::check_module(&m);
    assert!(!chk.has_errors(), "{:?}", chk.diagnostics);
    let v = smt::verify_single_fn(&m, "sub").unwrap();
    assert_eq!(v.status, VerifyStatus::FallbackSim, "{v:?}");
    assert!(
        v.note
            .as_deref()
            .is_some_and(|n| n.starts_with("PRECONDITION_UNKNOWN")),
        "{v:?}"
    );
}

#[test]
fn text_length_callers_check_requires_and_prove_length_bounds() {
    let m = parse_module(
        r#"module m
        fn first(s: str) -> u64 requires { s.len() > 0 } { s.byte_at_or(0, 0) }
        fn ok() -> u64 ensures |r| { true } { first("x") }
        fn empty() -> u64 ensures |r| { true } { first("") }
        fn unguarded(s: str) -> u64 ensures |r| { true } { first(s) }
        fn g(s: str) -> u64 requires { s.len() > 3 } ensures |r| { r < 4 } { s.len() }"#,
    )
    .unwrap();
    let chk = axiom::check::check_module(&m);
    assert!(!chk.has_errors(), "{:?}", chk.diagnostics);
    for (name, expected) in [
        ("first", VerifyStatus::Unchecked),
        ("ok", VerifyStatus::Proven),
        ("empty", VerifyStatus::ProofFailed),
        ("unguarded", VerifyStatus::ProofFailed),
        ("g", VerifyStatus::ProofFailed),
    ] {
        let v = smt::verify_single_fn(&m, name).unwrap();
        assert_eq!(v.status, expected, "{name}: {v:?}");
    }
}

#[test]
fn text_equality_tracks_length_transitivity_and_contradictions() {
    verify_fn(
        r#"fn f(s: str) -> u64 requires { s == "ok" } ensures |r| { r == 2 } { s.len() }"#,
        "f",
        VerifyStatus::Proven,
    );
    verify_fn(
        "fn f(a: str, b: str, c: str) -> bool requires { a == b, b == c } ensures |r| { r } { a == c }",
        "f",
        VerifyStatus::Proven,
    );
    let m = parse_module(
        r#"module m
        fn f(s: str) -> u64 requires { s == "a", s == "b" } ensures |r| { r == 0 } { 0 }"#,
    )
    .unwrap();
    let chk = axiom::check::check_module(&m);
    assert!(!chk.has_errors(), "{:?}", chk.diagnostics);
    let v = smt::verify_single_fn(&m, "f").unwrap();
    assert_eq!(v.status, VerifyStatus::ProofFailed, "{v:?}");
    assert!(
        v.note
            .as_deref()
            .is_some_and(|n| n.starts_with("UNSATISFIABLE_PRECONDITION")),
        "{v:?}"
    );
}

#[test]
fn empty_string_is_unique_by_length_and_equality() {
    verify_fn(
        r#"fn is_empty(s: str) -> bool requires { s.len() == 0 } ensures |r| { r } { s == "" }"#,
        "is_empty",
        VerifyStatus::Proven,
    );
    verify_fn(
        r#"fn is_empty(s: str) -> bool ensures |r| { r == (s == "") } { s.len() == 0 }"#,
        "is_empty",
        VerifyStatus::Proven,
    );
}

#[test]
fn contradictory_requires_is_unsatisfiable_even_with_untracked_conjunct() {
    let m = parse_module(
        "module m
        struct Boxed { x: u64 }
        impl Boxed { fn flag(self) -> bool { true } }
        fn vacuous(b: Boxed, x: u64) -> u64
            requires { x > 10 && b.flag(), x < 5 }
            ensures |r| { r < 5 }
        { x }",
    )
    .unwrap();
    let chk = axiom::check::check_module(&m);
    assert!(!chk.has_errors(), "{:?}", chk.diagnostics);
    let v = smt::verify_single_fn(&m, "vacuous").unwrap();
    assert_eq!(v.status, VerifyStatus::ProofFailed, "{v:?}");
    assert!(
        v.note
            .as_deref()
            .is_some_and(|n| n.starts_with("UNSATISFIABLE_PRECONDITION")),
        "{v:?}"
    );
}
