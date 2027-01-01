//! Resident Axiom daemon: JSON-line requests over a local Unix socket.

use crate::ai::eval_probe;
use crate::ai::evidence::run_tests;
use crate::ai::recheck;
use crate::backend::inc_jit::{IncrementalJitEngine, IncrementalRunResult};
use crate::backend::worker::{self, Worker};
use crate::json::{self, Value, esc};
use crate::smt::VerifyStatus;
use crate::util::own_folder::own_user;
use crate::util::rpc;
use crate::verify::incremental::{
    CheckOutcome, IncrementalCheckReport, IncrementalDb, ModuleInput, ResidentReport,
};
use crate::verify::test_cache::EvalCache;
use std::io::{self, BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// Keeps the JIT cache of functions, proof cache, and pure eval cache in memory between requests.
pub struct AxiomDaemonEngine {
    pub jit: IncrementalJitEngine,
    pub verify_db: IncrementalDb,
    pub eval_cache: EvalCache,
}

impl Default for AxiomDaemonEngine {
    fn default() -> Self {
        Self::new()
    }
}

fn blocked_function(report: &CheckOutcome) -> Result<(), String> {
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

fn repo_map(path: &str) -> Result<String, String> {
    let index = crate::superopt::build_repo_spec_index(Path::new(path))?;
    let body = crate::superopt::render_repo_spec_json(&index).replace('\n', " ");
    Ok(format!("{{\"ok\":true,\"repo_map\":{body}}}"))
}

impl AxiomDaemonEngine {
    pub fn new() -> Self {
        Self {
            jit: IncrementalJitEngine::new(),
            verify_db: IncrementalDb::new(),
            eval_cache: EvalCache::default(),
        }
    }

    pub fn load_cache_from_dir(&mut self, dir: &Path) {
        self.verify_db = IncrementalDb::load_from_dir(dir);
        self.eval_cache = EvalCache::load_from_dir(dir);
    }

    pub fn save_cache_to_dir(&mut self, dir: &Path) -> Result<(), String> {
        self.eval_cache.persist_changes(dir);
        self.verify_db.save_to_dir(dir)
    }

    pub fn run_source(&mut self, source: &str) -> Result<IncrementalRunResult, String> {
        let (m, report) = self.verify_db.check_source(source)?;
        blocked_function(&report.outcome)?;
        Ok(self.jit.run_impl(m, "main")?)
    }

    pub fn check_source_incremental(
        &mut self,
        source: &str,
    ) -> Result<IncrementalCheckReport, String> {
        self.verify_db.check_source_report(source)
    }

    fn check_request(
        &mut self,
        request: &Value,
    ) -> Result<(ModuleInput<'static>, Arc<ResidentReport>), String> {
        match (request.get("path"), request.get("source")) {
            (Some(Value::String(path)), None) => {
                let merged = crate::workspace::load_workspace(Path::new(path))?.merged;
                let report = self.verify_db.check_resident(&merged);
                Ok((ModuleInput::Loaded(merged), Arc::new(report)))
            }
            (None, Some(Value::String(source))) => self.verify_db.check_source(source),
            _ => Err("a request needs either 'path' or 'source' as a string".into()),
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
            "eval" => self.eval(&request),
            "repo_map" => match request.get("path") {
                None => repo_map("."),
                Some(Value::String(path)) => repo_map(path),
                Some(_) => Err("'path' is not a string".into()),
            },
            "stats" => Ok(format!(
                "{{\"ok\":true,\"total_runs\":{},\"cumulative_cache_hits\":{},\"cumulative_recompiles\":{},\"verify_cache_entries\":{},\"eval_cache_entries\":{}}}",
                self.jit.total_runs,
                self.jit.cumulative_cache_hits,
                self.jit.cumulative_recompiles,
                self.verify_db.cache_len(),
                self.eval_cache.len()
            )),
            "shutdown" => Ok("{\"ok\":true,\"status\":\"shutting_down\"}".into()),
            _ if request == Value::Null => Err("the request is not JSON".into()),
            _ => Err("unknown axiomd cmd (use run|check|test|eval|repo_map|stats|shutdown)".into()),
        };
        let mut reply = reply.unwrap_or_else(|e| format!("{{\"ok\":false,\"error\":{}}}", esc(&e)));
        reply.push('\n');
        (reply, cmd == "shutdown")
    }

    fn eval(&mut self, request: &Value) -> Result<String, String> {
        let expr = request
            .get("expr")
            .and_then(Value::as_str)
            .ok_or_else(|| "eval request requires 'expr' string".to_owned())?;
        let module = match (request.get("path"), request.get("source")) {
            (Some(Value::String(path)), None) => {
                crate::workspace::load_workspace(Path::new(path))?.merged
            }
            (None, Some(Value::String(source))) => {
                crate::workspace::Sources::link_text(source)
                    .map_err(String::from)?
                    .merged
            }
            _ => return Err("eval request needs either 'path' or 'source' as a string".into()),
        };
        let res = eval_probe::eval_pure_expr(
            &module,
            expr,
            Some(&mut self.eval_cache),
            Some(&mut self.jit),
        )?;
        serde_json::to_string(&res).map_err(|e| e.to_string())
    }

    fn run(&mut self, request: &Value) -> Result<String, String> {
        let (m, report) = self.check_request(request)?;
        blocked_function(&report.outcome)?;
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
            report.outcome.cache_hits,
            report.outcome.z3_invocations
        ))
    }

    fn check(&mut self, request: &Value) -> Result<String, String> {
        let (mut input, report) = self.check_request(request)?;
        let t0 = Instant::now();
        let rep = &report.outcome;
        let mut verifications = rep.verifications.clone();
        let rechecks = recheck::recheck(input.module()?, &mut verifications);
        let count = |wanted: fn(&VerifyStatus) -> bool| {
            verifications.iter().filter(|v| wanted(&v.status)).count()
        };
        let failed = count(VerifyStatus::blocks_codegen);
        Ok(format!(
            "{{\"ok\":{},\"module\":{},\"tier0_errors\":{},\"proven\":{},\"failed\":{},\"z3_cache_hits\":{},\"z3_invocations\":{},\"early_cutoffs\":{},\"elapsed_us\":{},\"proof_rechecks\":{}}}",
            !rep.tier0.has_errors() && failed == 0,
            esc(&report.module_name),
            rep.tier0.diagnostics.len(),
            count(|s| *s == VerifyStatus::Proven),
            failed,
            rep.cache_hits,
            rep.z3_invocations,
            rep.early_cutoffs,
            report.elapsed_us + t0.elapsed().as_micros(),
            recheck::render_json(&rechecks)
        ))
    }

    fn test(&mut self, request: &Value) -> Result<String, String> {
        let (mut input, report) = self.check_request(request)?;
        let rep = &report.outcome;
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
                report.elapsed_us + t0.elapsed().as_micros()
            ));
        }
        let m = input.module()?;
        let tests = run_tests(m);
        let failed = tests.failures.len();
        Ok(format!(
            "{{\"ok\":{},\"passed\":{},\"failed\":{},\"without_a_check\":{},\"z3_cache_hits\":{},\"z3_invocations\":{},\"early_cutoffs\":{},\"elapsed_us\":{}}}",
            failed == 0,
            tests.passed.len(),
            failed,
            json::str_array(&tests.empty),
            rep.cache_hits,
            rep.z3_invocations,
            rep.early_cutoffs,
            report.elapsed_us + t0.elapsed().as_micros()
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
        let mut reply = worker.ask(line, Some(worker::REQUEST)).into_json();
        if !reply.ends_with('\n') {
            reply.push('\n');
        }
        let request = json::parse(line).unwrap_or(Value::Null);
        let shutdown = request.get("cmd").and_then(Value::as_str) == Some("shutdown");
        (reply, shutdown)
    })
}

/// Share one semantic workspace, keeping each client's drafts on its own connection.
#[cfg(unix)]
pub fn run_sessions(socket_path: &Path) -> Result<(), String> {
    run_sessions_with_hub(socket_path, Default::default())
}

#[cfg(unix)]
pub fn run_sessions_with_hub(
    socket_path: &Path,
    hub: crate::ai::semantic::protocol::SessionHub,
) -> Result<(), String> {
    const MAX_CLIENTS: usize = 32;
    let listener = listen(socket_path)?;
    let mut clients: Vec<thread::JoinHandle<io::Result<()>>> = Vec::new();
    for client in listener.incoming() {
        let Ok(client) = client else {
            thread::sleep(Duration::from_millis(100));
            continue;
        };
        clients.retain(|handle| !handle.is_finished());
        if clients.len() >= MAX_CLIENTS || user_of(&client).ok() != Some(own_user()) {
            continue;
        }
        let mut sessions = hub.connect();
        let attend = move || {
            client.set_write_timeout(Some(Duration::from_secs(10)))?;
            let mut reader = BufReader::new(&client);
            while let Some(line) = rpc::read_line(&mut reader, rpc::LIMIT)? {
                let mut reply = sessions.handle_line(&line).to_string();
                reply.push('\n');
                (&client).write_all(reply.as_bytes())?;
            }
            Ok(())
        };
        match crate::parser::pass_thread().spawn(attend) {
            Ok(handle) => clients.push(handle),
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
    Ok(())
}

/// The process that `run_daemon` starts.
#[cfg(unix)]
pub fn run_worker(cache_dir: Option<&Path>) -> std::io::Result<()> {
    let mut engine = AxiomDaemonEngine::new();
    if let Some(dir) = cache_dir {
        engine.load_cache_from_dir(dir);
    }
    // The next program can end this process, so new proofs are saved at once.
    let mut saved = engine.verify_db.cache_len();
    worker::serve(|line| {
        let (reply, _) = engine.handle_request_line(line);
        let proofs = engine.verify_db.cache_len();
        if let Some(dir) = cache_dir.filter(|_| proofs != saved) {
            let _ = engine.save_cache_to_dir(dir);
            saved = proofs;
        }
        reply
    })
}

/// The user who runs the program at the other end.
#[cfg(target_os = "linux")]
fn user_of(client: &UnixStream) -> io::Result<u32> {
    use std::ffi::{c_int, c_void};
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn getsockopt(
            socket: c_int,
            level: c_int,
            name: c_int,
            value: *mut c_void,
            size: *mut u32,
        ) -> c_int;
    }
    const SOL_SOCKET: c_int = 1;
    const SO_PEERCRED: c_int = 17;
    // A `struct ucred`: the process, the user and the group.
    let mut peer = [u32::MAX; 3];
    let mut size = std::mem::size_of_val(&peer) as u32;
    let value = peer.as_mut_ptr().cast();
    // SAFETY: the kernel writes at most `size` bytes to `peer`.
    match unsafe {
        getsockopt(
            client.as_raw_fd(),
            SOL_SOCKET,
            SO_PEERCRED,
            value,
            &mut size,
        )
    } {
        0 => Ok(peer[1]),
        _ => Err(io::Error::last_os_error()),
    }
}

/// The user who runs the program at the other end.
#[cfg(all(unix, not(target_os = "linux")))]
fn user_of(client: &UnixStream) -> io::Result<u32> {
    use std::ffi::c_int;
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn getpeereid(socket: c_int, user: *mut u32, group: *mut u32) -> c_int;
    }
    let (mut user, mut group) = (u32::MAX, u32::MAX);
    // SAFETY: writes one number to each place.
    match unsafe { getpeereid(client.as_raw_fd(), &mut user, &mut group) } {
        0 => Ok(user),
        _ => Err(io::Error::last_os_error()),
    }
}

/// The owner, the device and the number of the socket at `path`.
#[cfg(unix)]
fn socket_at(path: &Path) -> Option<(u32, u64, u64)> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let file = std::fs::symlink_metadata(path).ok()?;
    let socket = file.file_type().is_socket();
    socket.then(|| (file.uid(), file.dev(), file.ino()))
}

/// Listens at `path`. Only a socket that nobody serves any more is replaced.
#[cfg(unix)]
fn listen(path: &Path) -> Result<UnixListener, String> {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;
    let bind = || -> io::Result<UnixListener> {
        let listener = UnixListener::bind(path)?;
        // `umask` would also change what the other threads create.
        std::fs::set_permissions(path, Permissions::from_mode(0o600))?;
        Ok(listener)
    };
    let place = path.display();
    let fault = |e: io::Error| format!("cannot listen at {place}: {e}");
    match bind() {
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => {}
        bound => return bound.map_err(fault),
    }
    if socket_at(path).is_none() {
        return Err(format!("cannot listen at {place}: it is not a socket"));
    }
    match UnixStream::connect(path) {
        Ok(_) => Err(format!("a daemon already listens at {place}")),
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
            std::fs::remove_file(path).map_err(fault)?;
            bind().map_err(fault)
        }
        Err(e) => Err(fault(e)),
    }
}

/// A request with the way back to its client.
#[cfg(unix)]
struct Job {
    line: String,
    reply: mpsc::Sender<String>,
    client: UnixStream,
}

/// Reads the requests of one client. A client that is slow or silent only blocks itself.
///
/// Another user can connect before the socket has its rights, but is not served.
#[cfg(unix)]
fn attend(client: UnixStream, jobs: &mpsc::Sender<Job>) -> io::Result<()> {
    if user_of(&client)? != own_user() {
        return Ok(());
    }
    client.set_write_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(&client);
    while let Some(line) = rpc::read_line(&mut reader, rpc::LIMIT)? {
        let (reply, replies) = mpsc::channel();
        let job = Job {
            line: String::from_utf8(line).unwrap_or_default(),
            reply,
            client: client.try_clone()?,
        };
        let (Ok(()), Ok(reply)) = (jobs.send(job), replies.recv()) else {
            break;
        };
        (&client).write_all(reply.as_bytes())?;
    }
    Ok(())
}

#[cfg(unix)]
fn serve(socket_path: &Path, mut answer: impl FnMut(&str) -> (String, bool)) -> Result<(), String> {
    let listener = listen(socket_path)?;
    let own = socket_at(socket_path);
    eprintln!(
        "⚡ axiomd {} resident engine listening on {}",
        env!("CARGO_PKG_VERSION"),
        socket_path.display()
    );
    let (jobs, queue) = mpsc::channel();
    thread::spawn(move || {
        for client in listener.incoming() {
            let jobs = jobs.clone();
            let started = client.and_then(|client| {
                let attend = move || attend(client, &jobs);
                thread::Builder::new().spawn(attend).map(drop)
            });
            if started.is_err() {
                thread::sleep(Duration::from_millis(100));
            }
        }
    });
    for mut job in queue {
        let (reply, shutdown) = answer(&job.line);
        if shutdown {
            let _ = job.client.write_all(reply.as_bytes());
            break;
        }
        let _ = job.reply.send(reply);
    }
    if socket_at(socket_path) == own {
        let _ = std::fs::remove_file(socket_path);
    }
    Ok(())
}

/// Send a single JSON-line request to a running `axiomd` Unix socket, returning the reply line.
///
/// A socket of another user could answer anything, so nobody asks it.
#[cfg(unix)]
pub fn try_query_daemon(socket_path: &Path, request_json: &str) -> Option<String> {
    let (owner, ..) = socket_at(socket_path)?;
    if owner != own_user() {
        return None;
    }
    let mut stream = UnixStream::connect(socket_path).ok()?;
    if user_of(&stream).ok()? != own_user() {
        return None;
    }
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

#[cfg(all(
    test,
    any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    )
))]
mod mapping_tests {
    use super::AxiomDaemonEngine;
    use crate::backend::codegen_arm64::JitValue;
    use crate::backend::inc_jit::LinkedMappingRef;
    use crate::backend::jit_rt::VirtualHalGuard;
    use crate::parser::parse_module;

    const SOURCE: &str = r#"module strings
        fn number() -> u64 { "41".parse_u64().unwrap_or(0) }
        fn main() -> u64 { number() + 1 }"#;

    fn mapping(daemon: &AxiomDaemonEngine) -> LinkedMappingRef {
        daemon.jit.linked_mapping().expect("linked native image")
    }

    #[test]
    fn repeat_reuses_mapping_until_a_string_edit() {
        let mut daemon = AxiomDaemonEngine::new();
        assert_eq!(daemon.run_source(SOURCE).unwrap().value, JitValue::U64(42));
        let old = mapping(&daemon);
        let warm = daemon.run_source(SOURCE).unwrap();
        assert!(old.ptr_eq(&mapping(&daemon)));
        assert_eq!(warm.value, JitValue::U64(42));
        // `number`, `main` and the library functions of `parse_u64` and `unwrap_or`.
        assert_eq!((warm.cache_hits, warm.recompiled_fns), (6, 0));

        let edited = SOURCE.replace("41", "73");
        let changed = daemon.run_source(&edited).unwrap();
        assert!(!old.is_alive());
        assert_eq!(changed.value, JitValue::U64(74));
        assert_eq!((changed.cache_hits, changed.recompiled_fns), (5, 1));
        let current = mapping(&daemon);
        assert_eq!(daemon.run_source(&edited).unwrap().value, changed.value);
        assert!(current.ptr_eq(&mapping(&daemon)));
    }

    #[test]
    fn public_compilers_release_the_linked_mapping() {
        let mut daemon = AxiomDaemonEngine::new();
        let other = parse_module(&SOURCE.replace("41", "73")).unwrap();
        assert_eq!(daemon.run_source(SOURCE).unwrap().value, JitValue::U64(42));
        let first = mapping(&daemon);
        daemon
            .jit
            .compile_arm64_incremental(&other)
            .unwrap()
            .unwrap();
        assert!(daemon.jit.linked_mapping().is_none());
        assert!(!first.is_alive());

        assert_eq!(daemon.run_source(SOURCE).unwrap().value, JitValue::U64(42));
        let second = mapping(&daemon);
        daemon
            .jit
            .compile_x86_64_incremental(&other)
            .unwrap()
            .unwrap();
        assert!(daemon.jit.linked_mapping().is_none());
        assert!(!second.is_alive());
        assert_eq!(daemon.run_source(SOURCE).unwrap().value, JitValue::U64(42));
    }

    #[test]
    fn runtime_fault_and_retry_use_the_same_mapping() {
        let hal = VirtualHalGuard::enter(42);
        let mut daemon = AxiomDaemonEngine::new();
        let source = r#"module retry
            fn main() -> u64 uses { Fs } {
                let divisor: u64 = if Fs.write_text("probe", "ok") { 2 } else { 0 };
                84 / divisor
            }"#;
        assert_eq!(daemon.run_source(source).unwrap().value, JitValue::U64(42));
        let original = mapping(&daemon);
        hal.inject_fs_write_fault(true);
        let err = daemon.run_source(source).unwrap_err();
        assert!(err.contains("division by zero"), "{err}");
        assert!(original.ptr_eq(&mapping(&daemon)));

        hal.inject_fs_write_fault(false);
        assert_eq!(daemon.run_source(source).unwrap().value, JitValue::U64(42));
        assert!(original.ptr_eq(&mapping(&daemon)));
    }
}
