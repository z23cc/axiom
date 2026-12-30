//! Resident Axiom daemon: JSON-line requests over a local Unix socket.

use crate::ast::Item;
use crate::backend::inc_jit::{IncrementalJitEngine, IncrementalRunResult};
use crate::backend::worker::{self, Worker};
use crate::json::{self, esc, Value};
use crate::smt::VerifyStatus;
use crate::verify::incremental::{IncrementalCheckReport, IncrementalDb, ModuleInput};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// Keeps the JIT cache of functions and the proof cache in memory between requests.
pub struct AxiomDaemonEngine {
    pub jit: IncrementalJitEngine,
    pub verify_db: IncrementalDb,
}

impl Default for AxiomDaemonEngine {
    fn default() -> Self {
        Self::new()
    }
}

fn blocked_function(report: &IncrementalCheckReport) -> Result<(), String> {
    if report.tier0.has_errors() {
        return Err(format!("Tier 0 errors: {:?}", report.tier0.diagnostics));
    }
    match report
        .verifications
        .iter()
        .find(|v| v.status.blocks_codegen())
    {
        Some(v) => Err(format!("{}: {}", v.fn_name, v.status.as_str())),
        None => Ok(()),
    }
}

impl AxiomDaemonEngine {
    pub fn new() -> Self {
        Self {
            jit: IncrementalJitEngine::new(),
            verify_db: IncrementalDb::new(),
        }
    }

    pub fn load_cache_from_dir(&mut self, dir: &Path) {
        self.verify_db = IncrementalDb::load_from_dir(dir);
    }

    pub fn save_cache_to_dir(&self, dir: &Path) -> Result<(), String> {
        self.verify_db.save_to_dir(dir)
    }

    pub fn run_source(&mut self, source: &str) -> Result<IncrementalRunResult, String> {
        let (m, report) = self.verify_db.check_source(source)?;
        blocked_function(&report)?;
        Ok(self.jit.run_impl(m, "main")?)
    }

    pub fn check_source_incremental(
        &mut self,
        source: &str,
    ) -> Result<IncrementalCheckReport, String> {
        let (_, report) = self.verify_db.check_source(source)?;
        Ok(Arc::unwrap_or_clone(report))
    }

    fn check_request(
        &mut self,
        request: &Value,
    ) -> Result<(ModuleInput<'static>, Arc<IncrementalCheckReport>), String> {
        if let Some(path) = request.get("path").and_then(Value::as_str) {
            let ws = crate::workspace::load_workspace(Path::new(path))?;
            let report = self.verify_db.check_incremental(&ws.merged);
            Ok((ModuleInput::Loaded(ws.merged), Arc::new(report)))
        } else {
            let src = request
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or_default();
            self.verify_db.check_source(src)
        }
    }

    /// Dispatch a single JSON-line daemon request (`run` | `check` | `test` | `repo_map` | `stats` | `shutdown`).
    /// Returns `(json_line_with_newline, should_shutdown)`.
    pub fn handle_request_line(&mut self, line: &str) -> (String, bool) {
        let request = json::parse(line).unwrap_or(Value::Null);
        let cmd = request
            .get("cmd")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let reply = match cmd {
            "run" => self.run(&request),
            "check" => self.check(&request),
            "test" => self.test(&request),
            "repo_map" => {
                let path = request.get("path").and_then(Value::as_str).unwrap_or(".");
                crate::superopt::build_repo_spec_index(Path::new(path)).map(|idx| {
                    let body = crate::superopt::render_repo_spec_json(&idx).replace('\n', " ");
                    format!("{{\"ok\":true,\"repo_map\":{body}}}")
                })
            }
            "stats" => Ok(format!(
                "{{\"ok\":true,\"total_runs\":{},\"cumulative_cache_hits\":{},\"cumulative_recompiles\":{},\"verify_cache_entries\":{}}}",
                self.jit.total_runs,
                self.jit.cumulative_cache_hits,
                self.jit.cumulative_recompiles,
                self.verify_db.cache_len()
            )),
            "shutdown" => Ok("{\"ok\":true,\"status\":\"shutting_down\"}".into()),
            _ => Err("unknown axiomd cmd (use run|check|test|repo_map|stats|shutdown)".into()),
        };
        let mut reply = reply.unwrap_or_else(|e| format!("{{\"ok\":false,\"error\":{}}}", esc(&e)));
        reply.push('\n');
        (reply, cmd == "shutdown")
    }

    fn run(&mut self, request: &Value) -> Result<String, String> {
        let (m, report) = self.check_request(request)?;
        blocked_function(&report)?;
        worker::program_starts();
        let r = self.jit.run_impl(m, "main")?;
        Ok(format!(
            "{{\"ok\":true,\"value\":{},\"compile_us\":{},\"exec_ns\":{},\"cache_hits\":{},\"recompiled_fns\":{},\"parallel_threads\":{},\"z3_cache_hits\":{},\"z3_invocations\":{}}}",
            esc(&r.value.display()),
            r.compile_us,
            r.exec_ns,
            r.cache_hits,
            r.recompiled_fns,
            r.parallel_threads,
            report.cache_hits,
            report.z3_invocations
        ))
    }

    fn check(&mut self, request: &Value) -> Result<String, String> {
        let (_, rep) = self.check_request(request)?;
        let count = |wanted: fn(&VerifyStatus) -> bool| {
            rep.verifications
                .iter()
                .filter(|v| wanted(&v.status))
                .count()
        };
        let failed = count(VerifyStatus::blocks_codegen);
        Ok(format!(
            "{{\"ok\":{},\"module\":{},\"tier0_errors\":{},\"proven\":{},\"failed\":{},\"z3_cache_hits\":{},\"z3_invocations\":{},\"early_cutoffs\":{},\"elapsed_us\":{}}}",
            !rep.tier0.has_errors() && failed == 0,
            esc(&rep.module_name),
            rep.tier0.diagnostics.len(),
            count(|s| *s == VerifyStatus::Proven),
            failed,
            rep.cache_hits,
            rep.z3_invocations,
            rep.early_cutoffs,
            rep.elapsed_us
        ))
    }

    fn test(&mut self, request: &Value) -> Result<String, String> {
        let (mut input, rep) = self.check_request(request)?;
        let t0 = Instant::now();
        let z3_failed = rep
            .verifications
            .iter()
            .filter(|v| v.status.blocks_codegen())
            .count();
        if rep.tier0.has_errors() || z3_failed > 0 {
            return Ok(format!(
                "{{\"ok\":false,\"tier0_errors\":{},\"z3_failed\":{},\"z3_cache_hits\":{},\"z3_invocations\":{},\"elapsed_us\":{}}}",
                rep.tier0.diagnostics.len(),
                z3_failed,
                rep.cache_hits,
                rep.z3_invocations,
                rep.elapsed_us + t0.elapsed().as_micros()
            ));
        }
        let m = input.module()?;
        let (mut passed, mut failed) = (0usize, 0usize);
        for item in &m.items {
            if let Item::Test(t) = item {
                match crate::runtime::Interpreter::new(m, 0xA10_7E57).run_test(t) {
                    Ok(_) => passed += 1,
                    Err(_) => failed += 1,
                }
            }
        }
        Ok(format!(
            "{{\"ok\":{},\"passed\":{},\"failed\":{},\"z3_cache_hits\":{},\"z3_invocations\":{},\"early_cutoffs\":{},\"elapsed_us\":{}}}",
            failed == 0,
            passed,
            failed,
            rep.cache_hits,
            rep.z3_invocations,
            rep.early_cutoffs,
            rep.elapsed_us + t0.elapsed().as_micros()
        ))
    }

    /// Run a local Unix Domain Socket JSON-line server (`axiom daemon --socket <path>`).
    #[cfg(unix)]
    pub fn serve_unix_socket(&mut self, socket_path: &Path) -> Result<(), String> {
        serve(socket_path, |line| self.handle_request_line(line))
    }
}

/// `axiom daemon`: the engine, with the programs that it runs, is in the worker.
#[cfg(unix)]
pub fn run_daemon(socket_path: &Path, cache_dir: Option<PathBuf>) -> Result<(), String> {
    let mut args = vec!["daemon".to_owned()];
    args.extend(cache_dir.map(|dir| dir.display().to_string()));
    let mut worker = Worker::new(args);
    serve(socket_path, |line| {
        let outcome = worker.ask(line, Some(worker::REQUEST));
        let mut reply = outcome
            .result
            .unwrap_or_else(|e| format!("{{\"ok\":false,\"error\":{}}}\n", esc(&e)));
        if !outcome.output.is_empty() {
            let end = reply.rfind('}').unwrap_or(0);
            reply.insert_str(end, &format!(",\"output\":{}", esc(&outcome.output)));
        }
        let request = json::parse(line).unwrap_or(Value::Null);
        let shutdown = request.get("cmd").and_then(Value::as_str) == Some("shutdown");
        (reply, shutdown)
    })
}

/// The process that `run_daemon` starts.
#[cfg(unix)]
pub fn run_worker(cache_dir: Option<&Path>) -> std::io::Result<()> {
    let mut engine = AxiomDaemonEngine::new();
    if let Some(dir) = cache_dir {
        engine.load_cache_from_dir(dir);
    }
    worker::serve(|line| {
        let (reply, shutdown) = engine.handle_request_line(line);
        if let Some(dir) = cache_dir.filter(|_| shutdown) {
            let _ = engine.save_cache_to_dir(dir);
        }
        reply
    })
}

#[cfg(unix)]
fn serve(socket_path: &Path, mut answer: impl FnMut(&str) -> (String, bool)) -> Result<(), String> {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    let _ = std::fs::remove_file(socket_path);
    let listener = UnixListener::bind(socket_path).map_err(|e| {
        format!(
            "failed binding axiomd socket {}: {}",
            socket_path.display(),
            e
        )
    })?;
    eprintln!(
        "⚡ axiomd v3.2 resident engine listening on {}",
        socket_path.display()
    );
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else {
            continue;
        };
        let mut line = String::new();
        let mut reader = BufReader::new(&stream);
        if reader.read_line(&mut line).is_err() {
            continue;
        }
        let (resp, shutdown) = answer(&line);
        let _ = stream.write_all(resp.as_bytes());
        if shutdown {
            break;
        }
    }
    let _ = std::fs::remove_file(socket_path);
    Ok(())
}

/// Send a single JSON-line request to a running `axiomd` Unix socket, returning the reply line.
#[cfg(unix)]
pub fn try_query_daemon(socket_path: &Path, request_json: &str) -> Option<String> {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    let mut stream = UnixStream::connect(socket_path).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    stream.write_all(request_json.as_bytes()).ok()?;
    if !request_json.ends_with('\n') {
        stream.write_all(b"\n").ok()?;
    }
    let _ = stream.flush();
    let mut reply = String::new();
    let mut reader = BufReader::new(stream);
    reader.read_line(&mut reply).ok()?;
    (!reply.is_empty()).then_some(reply)
}
