//! Interpreter microbenchmarks for tests tagged with `[bench]`.

use crate::acp;
use crate::ast::{Item, Module, TestDef};
use crate::runtime::Interpreter;
use crate::workspace::load_workspace;
use serde_json::json;
use std::path::Path;
use std::time::{Duration, Instant};

struct Stats {
    min: f64,
    median: f64,
    mean: f64,
    max: f64,
}

fn measure(
    module: &Module,
    test: &TestDef,
    warmup: usize,
    samples: usize,
    iterations: usize,
) -> Result<Stats, (&'static str, String)> {
    let batch = || {
        let mut elapsed = Duration::ZERO;
        for _ in 0..iterations {
            // Isolate mutable state and exclude interpreter setup and teardown.
            let mut interpreter = Interpreter::new(module, 0xA10_7E57);
            let start = Instant::now();
            let result = interpreter.run_test(test);
            elapsed += start.elapsed();
            if let Err(fault) = result {
                let status = if fault.is_inconclusive() {
                    "INCONCLUSIVE"
                } else {
                    "FAIL"
                };
                return Err((status, fault.display()));
            }
        }
        Ok(elapsed.as_secs_f64() * 1e9 / iterations as f64)
    };
    for _ in 0..warmup {
        batch()?;
    }
    let mut times = Vec::new();
    for _ in 0..samples {
        times.push(batch()?);
    }
    times.sort_unstable_by(f64::total_cmp);
    Ok(Stats {
        min: times[0],
        median: (times[(samples - 1) / 2] + times[samples / 2]) / 2.0,
        mean: times.iter().sum::<f64>() / samples as f64,
        max: times[samples - 1],
    })
}

pub(super) fn run(
    path: &Path,
    filter: Option<&str>,
    warmup: usize,
    samples: usize,
    iterations: usize,
    json: bool,
) -> Result<(), String> {
    let mut benchmarks = Vec::new();
    let result = (|| {
        if samples == 0 || iterations == 0 {
            return Err("samples and iterations must be positive".to_string());
        }
        let ws = load_workspace(path)?;
        let report = acp::analyze_module(&ws.merged);
        if report.tier0.has_errors() {
            return Err(format!(
                "Tier 0 check failed:\n{}",
                acp::render_check_human(&report)
            ));
        }
        if report.tier1.iter().any(|v| v.status.blocks_codegen()) {
            return Err(format!(
                "Tier 1 Z3 proof failed:\n{}",
                acp::render_check_human(&report)
            ));
        }

        let mut failed = 0;
        for item in &ws.merged.items {
            let Item::Test(test) = item else { continue };
            let name = &test.name;
            if !name.contains("[bench]") || filter.is_some_and(|s| !name.contains(s)) {
                continue;
            }
            match measure(&ws.merged, test, warmup, samples, iterations) {
                Ok(Stats {
                    min,
                    median,
                    mean,
                    max,
                }) => {
                    benchmarks.push(json!({
                        "name": name, "status": "PASS",
                        "min_ns_per_op": min, "median_ns_per_op": median,
                        "mean_ns_per_op": mean, "max_ns_per_op": max,
                    }));
                    if !json {
                        println!(
                            "{name}: median {median:.2} ns/op (min {min:.2}, mean {mean:.2}, max {max:.2})"
                        );
                    }
                }
                Err((status, error)) => {
                    failed += 1;
                    benchmarks.push(json!({"name": name, "status": status, "error": error}));
                    if !json {
                        println!("{name}: {status}: {error}");
                    }
                }
            }
        }
        if benchmarks.is_empty() {
            return Err("no matching [bench] tests found".to_string());
        }
        if failed > 0 {
            return Err(format!("{failed} benchmark(s) failed or inconclusive"));
        }
        Ok(())
    })();
    if json {
        let status = match &result {
            Ok(()) => "PASS",
            Err(_) if benchmarks.is_empty() => "ERROR",
            Err(_) => "FAIL",
        };
        let mut output = json!({
            "status": status, "warmup": warmup, "samples": samples,
            "iterations": iterations, "benchmarks": benchmarks,
        });
        if let Err(error) = &result {
            output["error"] = json!(error);
        }
        println!("{output}");
    }
    result
}
