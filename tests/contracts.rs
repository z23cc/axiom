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

#[test]
fn mcp_parse_error_keeps_stream_usable() {
    use std::{io::Write, process::Stdio};
    let mut child = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .arg("mcp")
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
