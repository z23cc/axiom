mod model;

use model::{Limits, Model, Report, Status};
use std::{env, fs, process::ExitCode};

fn run() -> Result<u8, String> {
    let mut args = env::args().skip(1);
    let file = args.next().ok_or("usage: model_check FILE.ax [--max-states N] [--max-probes N] [--max-steps N] [--replay REPORT.json]")?;
    let mut limits = Limits::default();
    let mut replay = None;
    while let Some(flag) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        let n = || {
            value
                .parse::<usize>()
                .map_err(|_| format!("invalid {flag}"))
        };
        match flag.as_str() {
            "--max-states" => limits.states = n()?,
            "--max-probes" => limits.probes = n()?,
            "--max-steps" => limits.steps_per_call = n()?,
            "--replay" => replay = Some(value),
            _ => return Err(format!("unknown option: {flag}")),
        }
    }
    let read = |path: &str| fs::read_to_string(path).map_err(|e| format!("{path}: {e}"));
    let model = Model::parse(&read(&file)?, limits)?;
    if let Some(path) = replay {
        let report: Report = serde_json::from_str(&read(&path)?).map_err(|e| e.to_string())?;
        model.replay(&report)?;
        println!("{}", serde_json::json!({"status":"replayed"}));
        return Ok(0);
    }
    let report = model.check();
    println!(
        "{}",
        serde_json::to_string(&report).map_err(|e| e.to_string())?
    );
    Ok(match report.status {
        Status::Holds => 0,
        Status::Counterexample => 2,
        Status::Inconclusive => 3,
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
