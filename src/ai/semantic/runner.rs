use super::{Snapshot, Workspace};
use crate::ai::{evidence, program::Program};
use crate::backend::worker::{self, Worker};
use serde_json::{json, Value};

pub(super) fn test(snapshot: &Snapshot) -> Result<Value, String> {
    // Drop the worker and its process group after this snapshot, even on success.
    let outcome = Worker::new(vec!["semantic-test".into()])
        .ask(&snapshot.checkpoint().to_string(), Some(worker::REQUEST));
    let mut report = serde_json::from_str::<Result<Value, String>>(&outcome.result?)
        .map_err(|e| format!("invalid test worker response: {e}"))??;
    if !outcome.output.is_empty() {
        report["output"] = Value::String(outcome.output);
    }
    Ok(report)
}

pub(crate) fn serve() -> std::io::Result<()> {
    worker::serve(|request| serde_json::to_string(&run(request)).expect("JSON test result"))
}

fn run(request: &str) -> Result<Value, String> {
    let dir = worker::files().ok_or("missing test worker directory")?;
    std::env::set_current_dir(dir)
        .map_err(|e| format!("cannot enter test worker directory: {e}"))?;
    let checkpoint =
        serde_json::from_str(request).map_err(|e| format!("invalid checkpoint: {e}"))?;
    let snapshot = Workspace::restore(checkpoint)?.snapshot();
    let program = Program::load_virtual(snapshot.entry(), snapshot.files())?;
    let tests = {
        let _running = worker::Running::start();
        evidence::run_tests(program.whole())
    };
    Ok(json!({
        "total": tests.total,
        "passed": tests.passed,
        "failures": tests.failures,
        "empty": tests.empty,
        "success": tests.total > 0 && tests.passed.len() == tests.total,
    }))
}
