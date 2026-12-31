use super::{Snapshot, Transaction, Workspace};
use crate::ai::evidence;
use crate::ast::{Item, Module};
use crate::backend::worker::{self, Worker};
use crate::frontend::fn_key::{Digest, item_keys};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) fn test(snapshot: &Snapshot, sandbox: bool) -> Result<Value, String> {
    request_tests(snapshot, None, sandbox)
}

fn test_keys(module: &Module) -> impl Iterator<Item = (usize, Digest)> + '_ {
    module
        .items
        .iter()
        .zip(item_keys(module))
        .enumerate()
        .filter_map(|(i, (item, key))| matches!(item, Item::Test(_)).then_some((i, key.digest)))
}

pub(super) fn affected(
    tx: &Transaction,
    snapshot: &Snapshot,
    sandbox: bool,
) -> Result<Value, String> {
    // Keys include transitive dependencies but ignore source offsets. Count
    // occurrences because separate modules can contain identical tests.
    let mut baseline = BTreeMap::<Digest, usize>::new();
    for (_, key) in test_keys(tx.base.analysis.program.whole()) {
        *baseline.entry(key).or_default() += 1;
    }
    let mut selected = Vec::new();
    for (index, key) in test_keys(tx.analysis().program.whole()) {
        match baseline.get_mut(&key) {
            Some(n) if *n > 0 => *n -= 1,
            _ => selected.push(index),
        }
    }
    if selected.is_empty() {
        return Ok(json!({"total":0,"passed":0}));
    }
    request_tests(snapshot, Some(&selected), sandbox)
}

fn request_tests(
    snapshot: &Snapshot,
    selected: Option<&[usize]>,
    sandbox: bool,
) -> Result<Value, String> {
    // Drop the worker and its process group after this snapshot, even on success.
    let mode = if sandbox {
        "semantic-sandbox"
    } else {
        "semantic-test"
    };
    let outcome = Worker::new(vec![mode.into()]).ask(
        &json!([snapshot.checkpoint(), selected]).to_string(),
        Some(worker::REQUEST),
    );
    let mut report =
        serde_json::from_str::<Result<Value, String>>(&outcome.result.map_err(|e| {
            if sandbox {
                format!("sandbox trace: worker stopped: {e}")
            } else {
                e
            }
        })?)
        .map_err(|e| format!("invalid test worker response: {e}"))??;
    if selected.is_none() && !outcome.output.is_empty() {
        report["output"] = Value::String(outcome.output);
    }
    Ok(report)
}

pub(crate) fn serve(sandbox: bool) -> std::io::Result<()> {
    worker::serve(|request| {
        serde_json::to_string(&run(request, sandbox)).expect("JSON test result")
    })
}

fn run(request: &str, sandbox: bool) -> Result<Value, String> {
    let dir = worker::files().ok_or("missing test worker directory")?;
    std::env::set_current_dir(dir)
        .map_err(|e| format!("cannot enter test worker directory: {e}"))?;
    let (checkpoint, selected): (Value, Option<Vec<usize>>) =
        serde_json::from_str(request).map_err(|e| format!("invalid checkpoint: {e}"))?;
    let workspace = Workspace::restore(checkpoint)?;
    let head = workspace.head.into_inner().expect("fresh workspace");
    let program = &head.analysis.program;
    let _running = worker::Running::start();
    if sandbox {
        if crate::check::check_module(program.whole()).has_errors() {
            return Err("sandbox trace: Tier 0 check failed".into());
        }
        worker::sandbox_limits()?;
    }
    if let Some(selected) = selected {
        let mut module = program.whole().clone();
        let mut index = 0;
        module.items.retain(|item| {
            let keep = !matches!(item, Item::Test(_)) || selected.binary_search(&index).is_ok();
            index += 1;
            keep
        });
        let tests = evidence::run_tests_in(&module, sandbox);
        if tests.total != selected.len() {
            return Err("test selection mismatch".into());
        }
        let mut report = json!({"total":tests.total,"passed":tests.passed.len()});
        if tests.total != tests.passed.len() {
            report["failures"] = json!(
                tests
                    .failures
                    .into_iter()
                    .chain(
                        tests
                            .empty
                            .into_iter()
                            .map(|name| format!("no checks: {name}"))
                    )
                    .take(5)
                    .map(|s| s.chars().take(256).collect::<String>())
                    .collect::<Vec<_>>()
            );
        }
        return Ok(report);
    }
    let tests = evidence::run_tests_in(program.whole(), sandbox);
    Ok(json!({
        "total": tests.total,
        "passed": tests.passed,
        "failures": tests.failures,
        "empty": tests.empty,
        "success": tests.total > 0 && tests.passed.len() == tests.total,
    }))
}
