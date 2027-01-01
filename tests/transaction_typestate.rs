use crate::engines;
use crate::support;

use axiom::{acp::analyze_source, smt::VerifyStatus};

const TRANSACTION: &str = include_str!("../examples/typestate/transaction.ax");
const TICKET: &str = include_str!("../examples/typestate/ticket.ax");

#[test]
fn transactions_and_admission_are_proven_and_run() {
    for (source, functions) in [(TRANSACTION, 6), (TICKET, 2)] {
        let report = analyze_source(source).unwrap();
        assert!(!report.tier0.has_errors(), "{:?}", report.tier0.diagnostics);
        assert_eq!(report.tier1.len(), functions);
        for proof in report.tier1 {
            assert_eq!(proof.status, VerifyStatus::Proven, "{proof:?}");
            assert!(proof.obligations_checked > 0, "{proof:?}");
            assert_eq!(
                proof.obligations_checked, proof.obligations_proven,
                "{proof:?}"
            );
        }
        engines::runs(source, engines::ENGINES, "42");
    }
}

#[track_caller]
fn rejected(example: &str, misuse: &str, code: &str) {
    let source = format!("{example}\n{misuse}");
    let (out, _) = support::cli(&source, &["check", "--json"], 2);
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["status"], "TIER0_ERROR", "{misuse}: {out}");
    let diagnostics = report["tier0_diagnostics"].as_array().unwrap();
    assert!(
        diagnostics
            .iter()
            .any(|d| d["symbol"] == "bad" && d["severity"] == "ERROR" && d["code"] == code),
        "{misuse}: expected {code}, got {diagnostics:?}"
    );
}

#[test]
fn only_prepared_transactions_can_finish() {
    for body in [
        "let tx = begin(50); commit(take tx).balance",
        "let tx = begin(50); rollback(take tx).balance",
        "let tx = begin(50); let p = prepare(take tx, 8);
         let done = commit(take p); rollback(take done).balance",
        "let tx = begin(50); let p = prepare(take tx, 8);
         let done = rollback(take p); commit(take done).balance",
    ] {
        rejected(
            TRANSACTION,
            &format!("fn bad() -> u64 {{ {body} }}"),
            "TYPE_MISMATCH",
        );
    }
}

#[test]
fn preparing_or_finishing_consumes_the_input() {
    for body in [
        "let p = prepare(take tx, 8); tx.balance",
        "let p = prepare(take tx, 8); let first = commit(take p); commit(take p).balance",
        "let p = prepare(take tx, 8); let first = rollback(take p); commit(take p).balance",
    ] {
        rejected(
            TRANSACTION,
            &format!("fn bad() -> u64 {{ let tx = begin(50); {body} }}"),
            "AFFINE_USE_AFTER_MOVE",
        );
    }
    rejected(
        TRANSACTION,
        "fn bad(take tx: Transaction<Prepared>) -> u64 { tx.debit.before }",
        "LINEAR_UNCONSUMED_STATE",
    );
}

#[test]
fn admission_requires_an_explicit_move_of_an_issued_ticket() {
    for (body, code) in [
        ("admit(ticket).seat", "AFFINE_MISSING_TAKE"),
        (
            "let first = admit(take ticket); admit(take ticket).seat",
            "AFFINE_USE_AFTER_MOVE",
        ),
        (
            "let entry = admit(take ticket); admit(take entry).seat",
            "TYPE_MISMATCH",
        ),
    ] {
        rejected(
            TICKET,
            &format!("fn bad() -> u64 {{ let ticket = new Ticket.Issued {{ seat: 42 }}; {body} }}"),
            code,
        );
    }
}

#[test]
fn admitting_a_ticket_consumes_all_its_aliases() {
    for body in [
        "let first = admit(take ticket); admit(take copy).seat",
        "let first = admit(take copy); admit(take ticket).seat",
    ] {
        rejected(
            TICKET,
            &format!(
                "fn bad() -> u64 {{
                    let ticket = new Ticket.Issued {{ seat: 42 }};
                    let copy = ticket;
                    {body}
                }}"
            ),
            "AFFINE_USE_AFTER_MOVE",
        );
    }
}

#[test]
fn either_alias_can_be_consumed_once_and_fresh_tickets_are_independent() {
    for body in [
        "let copy = ticket; admit(take copy).seat",
        "let copy = ticket; admit(take ticket).seat",
        "let other = new Ticket.Issued { seat: 42 };
         let first = admit(take ticket); first.seat + admit(take other).seat",
    ] {
        let source = format!(
            "{TICKET}\nfn good() -> u64 {{ let ticket = new Ticket.Issued {{ seat: 42 }}; {body} }}"
        );
        support::cli(&source, &["check", "--json"], 0);
    }
}

#[test]
fn a_taken_ticket_must_be_consumed_on_every_path() {
    for body in [
        "if flag { admit(take ticket).seat } else { 0 }",
        "if flag { 0 } else { admit(take ticket).seat }",
        "if flag { let entry = admit(take ticket); } else {} 0",
        "if flag {} else { let entry = admit(take ticket); } 0",
        "if flag { let entry = admit(take ticket); } 0",
        "match (flag, 1) { (true, _) => admit(take ticket).seat, _ => 0 }",
        "match (flag, 1) { (true, _) => 0, _ => admit(take ticket).seat }",
        "if flag { return 0; } admit(take ticket).seat",
        "if flag { return admit(take ticket).seat; } 0",
        "if flag { return 0; } else { return admit(take ticket).seat; }",
        "if flag { return admit(take ticket).seat; } else { return 0; }",
    ] {
        rejected(
            TICKET,
            &format!("fn bad(take ticket: Ticket<Issued>, flag: bool) -> u64 {{ {body} }}"),
            "LINEAR_UNCONSUMED_STATE",
        );
    }
}

#[test]
fn each_path_can_consume_a_different_alias_of_a_taken_ticket() {
    for body in [
        "if flag { admit(take ticket).seat } else { admit(take copy).seat }",
        "if flag { let entry = admit(take copy); } else { let entry = admit(take ticket); } 0",
        "if flag { admit(take copy).seat } else { admit(take ticket).seat }",
        "if flag { return admit(take copy).seat; } admit(take ticket).seat",
    ] {
        let source = format!(
            "{TICKET}\nfn good(take ticket: Ticket<Issued>, flag: bool) -> u64 {{
                let copy = ticket;
                {body}
            }}"
        );
        support::cli(&source, &["check", "--json"], 0);
    }
}

#[test]
fn a_local_ticket_can_be_consumed_on_only_one_path() {
    let source = format!(
        "{TICKET}\nfn good(flag: bool) -> u64 {{
            let ticket = new Ticket.Issued {{ seat: 42 }};
            if flag {{ admit(take ticket).seat }} else {{ 0 }}
        }}"
    );
    support::cli(&source, &["check", "--json"], 0);
}

#[test]
fn copying_a_scalar_leaves_both_names_usable() {
    let source =
        format!("{TICKET}\nfn good() -> u64 {{ let seat = 42; let copy = seat; seat + copy }}");
    support::cli(&source, &["check", "--json"], 0);
}
