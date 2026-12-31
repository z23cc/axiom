#[allow(dead_code)]
mod support;

use std::fs;
use std::process::Command;

fn assert_native_and_wasm(case: &str, source: &str, expected: u64) {
    let ledger = fs::read_to_string("examples/ledger/ledger.ax").unwrap();
    let files = [("ledger.ax", ledger.as_str())];
    let args = ["build", "--target", "native", "-o", "./program", "--run"];
    let (out, _) = support::workspace(source, &files, &args, 0);
    assert!(
        out.trim_end()
            .ends_with(&format!("[Axiom Native] {expected}")),
        "{case}: {out}"
    );

    let target =
        std::env::temp_dir().join(format!("axiom-ledger-{}-{case}.wasm", std::process::id()));
    let args = ["build", "--target", "wasm", "-o", target.to_str().unwrap()];
    support::workspace(source, &files, &args, 0);
    let result = Command::new("node")
        .args([
            "-e",
            r#"
            const bytes = require('node:fs').readFileSync(process.argv[1]);
            const unexpected = () => { throw new Error("unexpected host call"); };
            const env = { rpc_call: unexpected, clock_now: unexpected };
            const instance = new WebAssembly.Instance(new WebAssembly.Module(bytes), { env });
            const result = require('node:vm').runInNewContext(
                'instance.exports.main()', { instance }, { timeout: 5000 }
            );
            process.stdout.write(result.toString());
        "#,
        ])
        .arg(&target)
        .output();
    fs::remove_file(target).unwrap();
    let output = result.expect("Node.js is required to execute Wasm");
    assert!(output.status.success(), "{case}: {output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        expected.to_string(),
        "{case}: Wasm"
    );
}

#[test]
fn replay_example_returns_42() {
    let source = fs::read_to_string("examples/ledger/replay.ax").unwrap();
    assert_native_and_wasm("replay", &source, 42);
}

#[test]
fn transfers_update_both_balances_and_emit_once_even_at_u64_limits() {
    let source = r#"module transfers
import ledger;

fn correct_state(s: State, left: u64, right: u64, cmd: Command) -> bool {
    s.left == left && s.right == right && s.last_id == cmd.id
        && s.last_from == cmd.from && s.last_amount == cmd.amount
}

fn correct_event(event: Option<Event>, cmd: Command) -> bool {
    match event {
        Option<Event>.Some as e => e.value.id == cmd.id && e.value.from == cmd.from && e.value.amount == cmd.amount,
        Option<Event>.None => false,
    }
}

fn transfer_and_retry(s: State, cmd: Command, left: u64, right: u64) -> Result<Transition, LedgerError> {
    let sent = apply(s, cmd)?;
    if !correct_state(sent.state, left, right, cmd) || !correct_event(sent.event, cmd) {
        return new Result<Transition, LedgerError>.Err { error: new LedgerError { code: 10 } };
    }
    apply(sent.state, cmd)
}

fn replay_ok(t: Transition, left: u64, right: u64, cmd: Command) -> bool {
    let silent = match t.event {
        Option<Event>.Some => false,
        Option<Event>.None => true,
    };
    silent && correct_state(t.state, left, right, cmd)
}

fn round_trip(last: Command) -> Result<Transition, LedgerError> {
    let max = 18446744073709551615;
    let first = new Command { id: 1, from: 0, amount: max };
    let retry = transfer_and_retry(initial(max, 0), first, 0, max)?;
    if !replay_ok(retry, 0, max, first) {
        return new Result<Transition, LedgerError>.Err { error: new LedgerError { code: 11 } };
    }
    transfer_and_retry(retry.state, last, 7, 18446744073709551608)
}

fn main() -> u64 {
    let last = new Command { id: 18446744073709551615, from: 1, amount: 7 };
    match round_trip(last) {
        Result<Transition, LedgerError>.Ok as ok => if replay_ok(ok.value, 7, 18446744073709551608, last) { 42 } else { 12 },
        Result<Transition, LedgerError>.Err as err => err.error.code,
    }
}
"#;
    assert_native_and_wasm("transfers", source, 42);
}

#[test]
fn invalid_commands_return_distinct_ledger_errors() {
    let source = r#"module errors
import ledger;

fn code(s: State, id: u64, from: u64, amount: u64) -> u64 {
    match apply(s, new Command { id: id, from: from, amount: amount }) {
        Result<Transition, LedgerError>.Ok => 0,
        Result<Transition, LedgerError>.Err as e => e.error.code,
    }
}

fn main() -> u64 {
    let s = new State { left: 9, right: 4, last_id: 7, last_from: 0, last_amount: 2 };
    let max = 18446744073709551615;
    if code(initial(9, 4), 0, 0, 2) != 1 { return 1; }
    if code(s, 6, 0, 2) != 1 { return 2; }
    if code(s, 7, 1, 2) != 2 { return 3; }
    if code(s, 7, 0, 3) != 2 { return 4; }
    if code(s, 8, 2, 1) != 3 { return 5; }
    if code(s, 8, 1, 0) != 4 { return 6; }
    if code(s, 8, 0, 10) != 5 { return 7; }
    if code(s, 8, 1, 5) != 5 { return 8; }
    if code(initial(1, max), 1, 0, 1) != 6 { return 9; }
    if code(initial(18446744073709551614, 2), 1, 1, 2) != 6 { return 10; }
    if code(initial(0, 0), 0, 0, 0) != 1 { return 11; }
    42
}
"#;
    assert_native_and_wasm("errors", source, 42);
}

#[test]
fn arbitrary_opening_balances_and_one_step_prove_conservation() {
    let source = include_str!("../examples/ledger/conservation.ax");
    let ledger = include_str!("../examples/ledger/ledger.ax");
    let check = |program: &str, exit| {
        let (out, _) = support::workspace(
            program,
            &[("ledger.ax", ledger)],
            &["check", "--no-cache", "--json"],
            exit,
        );
        let report: serde_json::Value = serde_json::from_str(&out).unwrap();
        let rows = report["tier1_verifications"].as_array().unwrap();
        rows.iter()
            .map(|v| {
                let name = v["symbol"].as_str().unwrap().split_once('#').unwrap().0;
                (name.to_owned(), v["status"].as_str().unwrap().to_owned())
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let statuses = check(source, 0);
    for name in [
        "conservation.start",
        "conservation.advance",
        "conservation.ledger__apply",
    ] {
        assert_eq!(statuses[name], "PROVEN");
    }
    let reset = source.replace(
        "Err(_) => state",
        "Err(_) => new State { left: 0, right: state.right, last_id: state.last_id,
          last_from: state.last_from, last_amount: state.last_amount }",
    );
    assert_eq!(check(&reset, 2)["conservation.advance"], "PROOF_FAILED");
}
