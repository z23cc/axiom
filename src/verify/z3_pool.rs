//! Multi-Core Concurrent Persistent Z3 SMT-LIB2 Daemon Pool + Lock-Contention-Free Query Cache.
//!
//! Eliminates both repeated `fork+exec` overhead AND single-mutex serialization:
//! - Shared `RwLock<HashMap<[u8; 32], Z3Reply>>` allows parallel O(1) cache hits with zero contention.
//! - Idle pool of up to `min(num_cpus, 8)` warm `z3 -in -smt2` worker daemons executes multiple
//!   SMT proofs simultaneously across CPU cores (popping a session, running unlocked, and returning it).

use crate::sha256::sha256_bytes;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};

const SENTINEL: &str = "__AXIOM_Z3_DONE__";

#[derive(Debug, Clone)]
pub struct Z3Reply {
    pub status: String,
    pub model_raw: String,
}

struct Z3Session {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

/// macOS has no `pipe2`, so a process that starts while another thread creates a pipe can inherit
/// it. A worker lives as long as the compiler: it would keep that pipe open, and whoever reads it,
/// such as the thread that waits for clang, would never see its end.
#[cfg(target_os = "macos")]
fn close_inherited_descriptors(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    extern "C" {
        fn getdtablesize() -> i32;
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }
    const F_SETFD: i32 = 2;
    const FD_CLOEXEC: i32 = 1;
    // SAFETY: both calls are async-signal-safe and only change the new process.
    unsafe {
        command.pre_exec(|| {
            for fd in 3..getdtablesize() {
                fcntl(fd, F_SETFD, FD_CLOEXEC);
            }
            Ok(())
        });
    }
}

impl Z3Session {
    fn spawn() -> Result<Self, String> {
        let z3_bin = if std::path::Path::new("/opt/homebrew/bin/z3").exists() {
            "/opt/homebrew/bin/z3"
        } else {
            "z3"
        };
        let mut command = Command::new(z3_bin);
        command
            .args(["-in", "-smt2"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(target_os = "macos")]
        close_inherited_descriptors(&mut command);
        let mut child = command
            .spawn()
            .map_err(|e| format!("failed to spawn persistent z3: {}", e))?;
        let stdin = child.stdin.take().ok_or("z3 missing stdin")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("z3 missing stdout")?);
        Ok(Z3Session {
            child,
            stdin,
            stdout,
        })
    }

    fn submit(&mut self, script: &str) -> Result<(), String> {
        // Resource settings survive (reset) on some Z3 builds. A cheap
        // rewrite must never cap the following proof on this worker.
        self.stdin
            .write_all(b"(reset)\n(set-option :rlimit 0)\n(set-option :timeout 0)\n")
            .map_err(|e| e.to_string())?;
        self.stdin
            .write_all(script.as_bytes())
            .map_err(|e| e.to_string())?;
        self.stdin
            .write_all(format!("\n(echo \"{}\")\n", SENTINEL).as_bytes())
            .map_err(|e| e.to_string())?;
        self.stdin.flush().map_err(|e| e.to_string())?;

        Ok(())
    }

    fn run_query(&mut self, script: &str, get_value_cmd: Option<&str>) -> Result<Z3Reply, String> {
        self.submit(script)?;

        let mut status = String::new();
        let mut line = String::new();
        loop {
            line.clear();
            let n = self
                .stdout
                .read_line(&mut line)
                .map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("z3 pipe closed unexpectedly".into());
            }
            if line.contains(SENTINEL) {
                break;
            }
            let tr = line.trim();
            if status.is_empty() && !tr.is_empty() {
                status = tr.to_string();
            }
        }

        let mut model_raw = String::new();
        if status == "sat" {
            if let Some(gv) = get_value_cmd {
                self.stdin
                    .write_all(gv.as_bytes())
                    .map_err(|e| e.to_string())?;
                self.stdin
                    .write_all(format!("\n(echo \"{}\")\n", SENTINEL).as_bytes())
                    .map_err(|e| e.to_string())?;
                self.stdin.flush().map_err(|e| e.to_string())?;
                loop {
                    line.clear();
                    let n = self
                        .stdout
                        .read_line(&mut line)
                        .map_err(|e| e.to_string())?;
                    if n == 0 {
                        return Err("z3 pipe closed during get-value".into());
                    }
                    if line.contains(SENTINEL) {
                        break;
                    }
                    if !model_raw.is_empty() {
                        model_raw.push(' ');
                    }
                    model_raw.push_str(line.trim());
                }
            }
        }

        Ok(Z3Reply { status, model_raw })
    }

    fn run_batch_statuses(&mut self, script: &str, count: usize) -> Result<Vec<String>, String> {
        self.submit(script)?;

        let mut statuses = Vec::with_capacity(count);
        let mut line = String::new();
        loop {
            line.clear();
            let n = self
                .stdout
                .read_line(&mut line)
                .map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("z3 pipe closed unexpectedly during batch".into());
            }
            if line.contains(SENTINEL) {
                break;
            }
            let tr = line.trim();
            if matches!(tr, "unsat" | "sat" | "unknown") {
                statuses.push(tr.to_string());
            }
        }
        if statuses.len() != count {
            return Err(format!(
                "z3 batch status count mismatch: expected {count}, got {}",
                statuses.len()
            ));
        }
        Ok(statuses)
    }
}

impl Drop for Z3Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct MultiCoreZ3Pool {
    cache: RwLock<HashMap<[u8; 32], Z3Reply>>,
    idle_sessions: Mutex<Vec<Z3Session>>,
    max_idle: usize,
    queries_executed: AtomicUsize,
    cache_hits: AtomicUsize,
    workers_spawned: AtomicUsize,
}

fn z3_unsat_disk_path() -> std::path::PathBuf {
    std::env::temp_dir().join("axiom_v14_z3_unsat_cache.bin")
}

fn load_z3_unsat_disk_cache() -> HashMap<[u8; 32], Z3Reply> {
    let mut map = HashMap::new();
    let Ok(bytes) = std::fs::read(z3_unsat_disk_path()) else {
        return map;
    };
    if bytes.len() < 8 || &bytes[0..8] != b"AXZ314\0\0" {
        return map;
    }
    let mut pos = 8usize;
    while pos + 32 <= bytes.len() && map.len() < 16384 {
        let mut key = [0u8; 32];
        key.copy_from_slice(&bytes[pos..pos + 32]);
        pos += 32;
        map.insert(
            key,
            Z3Reply {
                status: "unsat".to_string(),
                model_raw: String::new(),
            },
        );
    }
    map
}

fn append_z3_unsat_disk_cache(key: &[u8; 32]) {
    let path = z3_unsat_disk_path();
    let needs_header = std::fs::metadata(&path)
        .map(|m| m.len() < 8)
        .unwrap_or(true);
    let mut rec = Vec::with_capacity(40);
    if needs_header {
        rec.extend_from_slice(b"AXZ314\0\0");
    }
    rec.extend_from_slice(key);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = f.write_all(&rec);
    }
}

fn pool() -> &'static MultiCoreZ3Pool {
    static POOL: OnceLock<MultiCoreZ3Pool> = OnceLock::new();
    POOL.get_or_init(|| {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        MultiCoreZ3Pool {
            cache: RwLock::new(load_z3_unsat_disk_cache()),
            idle_sessions: Mutex::new(Vec::new()),
            max_idle: cores.clamp(2, 8),
            queries_executed: AtomicUsize::new(0),
            cache_hits: AtomicUsize::new(0),
            workers_spawned: AtomicUsize::new(0),
        }
    })
}

/// Execute an SMT-LIB2 script (ending with `(check-sat)`) on the concurrent multi-core Z3 daemon pool,
/// optionally querying `get_value_cmd` (e.g. `(get-value (x y))`) when `sat`.
pub fn query_z3(script: &str, get_value_cmd: Option<&str>) -> Result<Z3Reply, String> {
    let mut key_buf = Vec::with_capacity(script.len() + 64);
    key_buf.extend_from_slice(script.as_bytes());
    if let Some(gv) = get_value_cmd {
        key_buf.push(0);
        key_buf.extend_from_slice(gv.as_bytes());
    }
    let key = sha256_bytes(&key_buf);
    let p = pool();

    // Fast parallel read-only cache check (zero writer contention!)
    if let Ok(cache_r) = p.cache.read() {
        if let Some(hit) = cache_r.get(&key).cloned() {
            p.cache_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(hit);
        }
    }

    // Pop an idle warm Z3 daemon OR spawn one lazily; run the query completely unlocked!
    for attempt in 0..2 {
        let mut session = {
            let mut idle = p.idle_sessions.lock().unwrap_or_else(|e| e.into_inner());
            idle.pop()
        };
        if session.is_none() {
            session = Some(Z3Session::spawn()?);
            p.workers_spawned.fetch_add(1, Ordering::Relaxed);
        }
        let mut sess = session.unwrap();
        match sess.run_query(script, get_value_cmd) {
            Ok(reply) => {
                // Return healthy warm session to idle pool
                {
                    let mut idle = p.idle_sessions.lock().unwrap_or_else(|e| e.into_inner());
                    if idle.len() < p.max_idle {
                        idle.push(sess);
                    }
                }
                p.queries_executed.fetch_add(1, Ordering::Relaxed);
                // Resource limits and solver errors are transient. Let later
                // verification attempts retry them, including entry checks.
                if matches!(reply.status.as_str(), "sat" | "unsat") {
                    if let Ok(mut cache_w) = p.cache.write() {
                        if cache_w.len() < 16384 && !cache_w.contains_key(&key) {
                            if reply.status == "unsat" {
                                append_z3_unsat_disk_cache(&key);
                            }
                            cache_w.insert(key, reply.clone());
                        }
                    }
                }
                return Ok(reply);
            }
            Err(e) => {
                // Drop broken session and respawn once
                drop(sess);
                if attempt == 1 {
                    return Err(e);
                }
            }
        }
    }
    Err("z3 daemon pool unavailable".into())
}

pub fn query_z3_unsat(script: &str) -> bool {
    query_z3(script, None)
        .map(|r| r.status == "unsat")
        .unwrap_or(false)
}

/// Execute multiple `(push 1) ... (check-sat) (pop 1)` checks against one shared declaration
/// header in a single Z3 pipe roundtrip, caching all-UNSAT batches in memory and on disk.
pub fn query_z3_batch_statuses(
    shared_header: &str,
    checks: &[String],
) -> Result<Vec<String>, String> {
    let mut script = String::with_capacity(
        shared_header.len() + checks.iter().map(|c| c.len() + 32).sum::<usize>(),
    );
    script.push_str(shared_header);
    for chk in checks {
        script.push_str("(push 1)\n");
        script.push_str(chk);
        script.push_str("(check-sat)\n(pop 1)\n");
    }

    let mut key_buf = Vec::with_capacity(script.len() + 8);
    key_buf.extend_from_slice(b"BATCH\0");
    key_buf.extend_from_slice(script.as_bytes());
    let key = sha256_bytes(&key_buf);
    let p = pool();

    if let Ok(cache_r) = p.cache.read() {
        if let Some(hit) = cache_r.get(&key) {
            if hit.status == "unsat" {
                p.cache_hits.fetch_add(1, Ordering::Relaxed);
                return Ok(vec!["unsat".to_string(); checks.len()]);
            }
        }
    }

    for attempt in 0..2 {
        let mut session = {
            let mut idle = p.idle_sessions.lock().unwrap_or_else(|e| e.into_inner());
            idle.pop()
        };
        if session.is_none() {
            session = Some(Z3Session::spawn()?);
            p.workers_spawned.fetch_add(1, Ordering::Relaxed);
        }
        let mut sess = session.unwrap();
        match sess.run_batch_statuses(&script, checks.len()) {
            Ok(statuses) => {
                {
                    let mut idle = p.idle_sessions.lock().unwrap_or_else(|e| e.into_inner());
                    if idle.len() < p.max_idle {
                        idle.push(sess);
                    }
                }
                p.queries_executed.fetch_add(1, Ordering::Relaxed);
                if statuses.iter().all(|s| s == "unsat") {
                    if let Ok(mut cache_w) = p.cache.write() {
                        if cache_w.len() < 16384 && !cache_w.contains_key(&key) {
                            append_z3_unsat_disk_cache(&key);
                            cache_w.insert(
                                key,
                                Z3Reply {
                                    status: "unsat".to_string(),
                                    model_raw: String::new(),
                                },
                            );
                        }
                    }
                }
                return Ok(statuses);
            }
            Err(e) => {
                drop(sess);
                if attempt == 1 {
                    return Err(e);
                }
            }
        }
    }
    Err("z3 daemon pool unavailable".into())
}

pub fn pool_stats() -> (usize, usize) {
    let p = pool();
    (
        p.queries_executed.load(Ordering::Relaxed),
        p.cache_hits.load(Ordering::Relaxed),
    )
}

pub fn pool_worker_count() -> usize {
    pool().workers_spawned.load(Ordering::Relaxed)
}

pub fn recommended_parallelism() -> usize {
    pool().max_idle
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn a_worker_does_not_keep_a_pipe_of_another_thread_open() {
        use std::io::Read;
        use std::os::fd::FromRawFd;
        use std::time::{Duration, Instant};
        extern "C" {
            fn pipe(ends: *mut i32) -> i32;
            fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        }
        const F_SETFL: i32 = 4;
        const O_NONBLOCK: i32 = 4;
        let mut ends = [0i32; 2];
        // A new pipe is inheritable, as between `pipe` and `fcntl` in the standard library.
        assert_eq!(unsafe { pipe(ends.as_mut_ptr()) }, 0);
        let [mut reader, writer] = ends.map(|fd| unsafe { std::fs::File::from_raw_fd(fd) });
        let worker = Z3Session::spawn().unwrap();
        drop(writer);
        unsafe { fcntl(ends[0], F_SETFL, O_NONBLOCK) };
        // Programs that other tests start now can hold the pipe too, but they end soon.
        let deadline = Instant::now() + Duration::from_secs(20);
        while reader.read(&mut [0]).is_err() {
            assert!(Instant::now() < deadline, "the worker holds the write end");
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(worker);
    }

    #[test]
    fn worker_resets_resource_limits_between_queries_and_batches() {
        let mut session = Z3Session::spawn().unwrap();
        let limited = "(set-option :rlimit 1)\n(check-sat)";
        let query = "(declare-const x Int)\n(assert (= (* x x) 4))\n(check-sat)";
        session.run_query(limited, None).unwrap();
        assert_eq!(session.run_query(query, None).unwrap().status, "sat");
        session.run_query(limited, None).unwrap();
        assert_eq!(session.run_batch_statuses(query, 1).unwrap(), ["sat"]);
    }
}
