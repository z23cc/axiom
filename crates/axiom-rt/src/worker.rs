//! Programs of the user run outside of the servers, in a process group with limits.
//!
//! A [`Worker`] is a second process of this compiler that keeps its caches between requests. What
//! it prints is data for the answer. The answer has a channel of its own, and each request has a
//! random name that the worker repeats, so a program that opens the channel cannot answer.

use crate::json::esc;
use crate::util::own_folder::{Scratch, own_folder};
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, parent_id};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// How long a program may run.
const PROGRAM: Duration = Duration::from_secs(3);
/// How long a whole request may take, with its proofs.
pub const REQUEST: Duration = Duration::from_secs(120);
/// How much memory all processes of a request may use together.
const MEMORY: u64 = 4 << 30;
/// How much of the output is kept.
const OUTPUT: usize = 64 << 10;
const TICK: Duration = Duration::from_millis(50);

const STARTED: u8 = 1;
const ANSWER: u8 = 2;
const ENDED: u8 = 3;
type Nonce = [u8; 16];

const POLLIN: i16 = 1;
const SIGKILL: i32 = 9;

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    #[cfg(target_os = "macos")]
    fn poll(fds: *mut PollFd, count: u32, timeout_ms: i32) -> i32;
    #[cfg(not(target_os = "macos"))]
    fn poll(fds: *mut PollFd, count: std::ffi::c_ulong, timeout_ms: i32) -> i32;
    fn kill(pid: i32, signal: i32) -> i32;
    fn dup2(from: i32, to: i32) -> i32;
    fn fflush(stream: *mut c_void) -> i32;
}

pub fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Waits until one of the streams has something to read, at most `timeout`.
fn ready<const N: usize>(streams: [&UnixStream; N], timeout: Duration) -> [bool; N] {
    let mut fds = streams.map(|s| PollFd {
        fd: s.as_raw_fd(),
        events: POLLIN,
        revents: 0,
    });
    // SAFETY: `fds` holds N entries for the time of the call.
    let found = unsafe { poll(fds.as_mut_ptr(), N as _, timeout.as_millis() as i32) };
    fds.map(|f| found > 0 && f.revents != 0)
}

#[cfg(target_os = "macos")]
fn memory_of_group(group: u32) -> u64 {
    unsafe extern "C" {
        fn proc_listpids(kind: u32, of: u32, buffer: *mut c_void, bytes: i32) -> i32;
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut c_void) -> i32;
    }
    const PROC_PGRP_ONLY: u32 = 2;
    const PHYSICAL_FOOTPRINT: usize = 9;
    let mut pids = [0i32; 256];
    let bytes = std::mem::size_of_val(&pids) as i32;
    // SAFETY: the kernel writes at most `bytes` bytes.
    let written = unsafe { proc_listpids(PROC_PGRP_ONLY, group, pids.as_mut_ptr().cast(), bytes) };
    let count = usize::try_from(written).unwrap_or(0) / std::mem::size_of::<i32>();
    pids[..count]
        .iter()
        .map(|&pid| {
            // `struct rusage_info_v0`: a UUID and ten counters.
            let mut usage = [0u64; 12];
            // SAFETY: flavor 0 fills exactly these 96 bytes.
            let ok = unsafe { proc_pid_rusage(pid, 0, usage.as_mut_ptr().cast()) } == 0;
            u64::from(ok) * usage[PHYSICAL_FOOTPRINT]
        })
        .sum()
}

#[cfg(not(target_os = "macos"))]
fn memory_of_group(group: u32) -> u64 {
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return 0;
    };
    let resident = |process: std::fs::DirEntry| {
        let stat = std::fs::read_to_string(process.path().join("stat")).ok()?;
        // The name in parentheses can hold any character. The fields after it are numbers.
        let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
        (fields.get(2)?.parse::<u32>().ok()? == group).then_some(())?;
        fields.get(21)?.parse::<u64>().ok()
    };
    processes.flatten().filter_map(resident).sum::<u64>() * 4096
}

enum Turn {
    Ended(ExitStatus),
    Spoke,
    Quiet,
}

/// A solver or worker can start while another thread has a descriptor that a new process inherits:
/// macOS has no `pipe2`, and the C runtime does not mark every file and socket.
#[cfg(target_os = "macos")]
pub fn close_inherited_descriptors(command: &mut Command) {
    /// `struct proc_fdinfo`
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Open {
        fd: i32,
        kind: u32,
    }
    unsafe extern "C" {
        fn getpid() -> i32;
        fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut c_void, size: i32) -> i32;
    }
    const PROC_PIDLISTFDS: i32 = 1;
    // The new process must not allocate.
    let mut list = vec![Open { fd: 0, kind: 0 }; 1024];
    // SAFETY: these calls are async-signal-safe and only change the new process.
    unsafe {
        command.pre_exec(move || {
            let size = std::mem::size_of_val(&list[..]) as i32;
            let used = proc_pidinfo(getpid(), PROC_PIDLISTFDS, 0, list.as_mut_ptr().cast(), size);
            if used > 0 && used < size {
                let count = used as usize / std::mem::size_of::<Open>();
                close_on_exec(list[..count].iter().map(|open| open.fd));
            } else {
                close_on_exec(0..MANY);
            }
            Ok(())
        });
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn close_inherited_descriptors(command: &mut Command) {
    unsafe extern "C" {
        fn syscall(number: i64, ...) -> i64;
    }
    const CLOSE_RANGE: i64 = 436;
    const CLOSE_RANGE_CLOEXEC: i64 = 4;
    // SAFETY: these calls are async-signal-safe and only change the new process.
    unsafe {
        command.pre_exec(|| {
            // Kernels before 5.11 refuse it.
            if syscall(CLOSE_RANGE, 3i64, i64::from(u32::MAX), CLOSE_RANGE_CLOEXEC) != 0 {
                close_on_exec(0..MANY);
            }
            Ok(())
        });
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn close_inherited_descriptors(_: &mut Command) {}

/// More descriptors than a process has open.
#[cfg(any(target_os = "macos", target_os = "linux"))]
const MANY: i32 = 1 << 16;

/// Closes these `descriptors`, but not the standard ones, when the new process starts its program.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn close_on_exec(descriptors: impl Iterator<Item = i32>) {
    unsafe extern "C" {
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }
    const F_SETFD: i32 = 2;
    const FD_CLOEXEC: i32 = 1;
    for fd in descriptors.filter(|&fd| fd > 2) {
        // SAFETY: this changes no memory, and nothing if `fd` is not open.
        unsafe { fcntl(fd, F_SETFD, FD_CLOEXEC) };
    }
}

/// A process with everything that it starts and its files. All of it ends with this value.
struct Group {
    child: Child,
    /// Removed after the processes that write to it have ended.
    _files: Scratch,
    output: UnixStream,
    printed: Vec<u8>,
    cut: bool,
    measured: Instant,
}

impl Drop for Group {
    fn drop(&mut self) {
        // SAFETY: `child` was started as the leader of this group.
        unsafe { kill(-(self.child.id() as i32), SIGKILL) };
        let _ = self.child.wait();
    }
}

impl Group {
    fn start(mut command: Command, stdin: Stdio, files: Scratch) -> io::Result<Group> {
        let (output, theirs) = UnixStream::pair()?;
        // Other threads of the server have connections open.
        close_inherited_descriptors(&mut command);
        let child = command
            .process_group(0)
            .stdin(stdin)
            .stdout(OwnedFd::from(theirs.try_clone()?))
            .stderr(OwnedFd::from(theirs))
            .spawn()?;
        Ok(Group {
            child,
            _files: files,
            output,
            printed: Vec::new(),
            cut: false,
            measured: Instant::now(),
        })
    }

    /// Keeps what was printed. It stops now and then, so that a program that prints without end
    /// does not keep the limits from being looked at.
    fn collect(&mut self) {
        let mut buffer = [0; 1 << 16];
        for _ in 0..64 {
            if !ready([&self.output], Duration::ZERO)[0] {
                break;
            }
            match self.output.read(&mut buffer) {
                Ok(n) if n > 0 => {
                    let kept = n.min(OUTPUT - self.printed.len());
                    self.printed.extend_from_slice(&buffer[..kept]);
                    self.cut |= kept < n;
                }
                _ => break,
            }
        }
    }

    fn output(&mut self) -> String {
        self.collect();
        let mut text = String::from_utf8_lossy(&std::mem::take(&mut self.printed)).into_owned();
        if std::mem::take(&mut self.cut) {
            text.push_str("\n[the rest of the output is not shown]");
        }
        text
    }

    fn turn(&mut self, channel: Option<&UnixStream>) -> Result<Turn, String> {
        let [printed, spoke] = match channel {
            Some(channel) => ready([&self.output, channel], TICK),
            None => [ready([&self.output], TICK)[0], false],
        };
        if printed {
            self.collect();
        }
        if spoke {
            return Ok(Turn::Spoke);
        }
        if let Some(status) = self.child.try_wait().map_err(|e| e.to_string())? {
            return Ok(Turn::Ended(status));
        }
        Ok(Turn::Quiet)
    }

    /// An error if the time or the memory of this group is used up.
    fn keep_limits(&mut self, ends: [&Option<End>; 2]) -> Result<(), String> {
        let mut ends = ends.into_iter().flatten();
        if let Some(end) = ends.find(|end| end.since.elapsed() > end.limit) {
            let seconds = end.limit.as_secs();
            return Err(format!("the {} was stopped after {seconds} s", end.what));
        }
        if self.measured.elapsed() > TICK {
            self.measured = Instant::now();
            if memory_of_group(self.child.id()) > MEMORY {
                let gib = MEMORY >> 30;
                return Err(format!("stopped at {gib} GiB of memory"));
            }
        }
        Ok(())
    }
}

/// What became of a request, and what the program printed.
pub struct Outcome {
    pub result: Result<String, String>,
    pub output: String,
}

impl Outcome {
    /// The answer, which is a JSON object, with the output of the program in it.
    pub fn into_json(self) -> String {
        let error = |e: String| format!("{{\"ok\":false,\"error\":{}}}", esc(&e));
        let mut reply = self.result.unwrap_or_else(error);
        if !self.output.is_empty() {
            let end = reply.rfind('}').unwrap_or(0);
            reply.insert_str(end, &format!(",\"output\":{}", esc(&self.output)));
        }
        reply
    }
}

struct End {
    what: &'static str,
    since: Instant,
    limit: Duration,
}

fn end_of(what: &'static str, limit: Duration) -> End {
    End {
        what,
        since: Instant::now(),
        limit,
    }
}

/// The compiler in a process of its own. A request that breaks it costs its caches, not the server.
pub struct Worker {
    args: Vec<String>,
    running: Option<(Group, UnixStream)>,
}

impl Worker {
    /// `args` are the arguments after `axiom worker`, the process id of the server and the folder
    /// for the files of the worker.
    pub fn new(args: Vec<String>) -> Self {
        Worker {
            args,
            running: None,
        }
    }

    fn started(&mut self) -> io::Result<&mut (Group, UnixStream)> {
        if let Some((group, _)) = &mut self.running
            && group.child.try_wait()?.is_some()
        {
            self.running = None;
        }
        if self.running.is_none() {
            let (channel, theirs) = UnixStream::pair()?;
            channel.set_write_timeout(Some(Duration::from_secs(10)))?;
            let mut command = Command::new(std::env::current_exe()?);
            let server = std::process::id().to_string();
            let files = Scratch::for_worker().map_err(io::Error::other)?;
            command.args(["worker", &server]).arg(files.path());
            command.args(&self.args);
            let group = Group::start(command, OwnedFd::from(theirs).into(), files)?;
            self.running = Some((group, channel));
        }
        self.running
            .as_mut()
            .ok_or_else(|| io::ErrorKind::NotConnected.into())
    }

    /// Answers `request`. Without a `limit` only a program that starts has one.
    pub fn ask(&mut self, request: &str, limit: Option<Duration>) -> Outcome {
        let (result, output) = match self.started() {
            Ok((group, channel)) => {
                let result = exchange(group, channel, request, limit);
                (result, group.output())
            }
            Err(e) => (Err(format!("cannot start a worker: {e}")), String::new()),
        };
        if result.is_err() {
            self.running = None;
        }
        Outcome { result, output }
    }
}

fn exchange(
    group: &mut Group,
    channel: &mut UnixStream,
    request: &str,
    limit: Option<Duration>,
) -> Result<String, String> {
    let fault = |e: io::Error| format!("the connection to the worker broke: {e}");
    let nonce: Nonce = random().map_err(fault)?;
    send(channel, &nonce, ANSWER, request.as_bytes()).map_err(fault)?;
    let whole = limit.map(|limit| end_of("request", limit));
    let mut program = None;
    let mut running = 0u32;
    let mut incoming = Vec::new();
    let mut buffer = [0; 1 << 16];
    let mut open = true;
    loop {
        match group.turn(open.then_some(&*channel))? {
            Turn::Quiet => {}
            Turn::Ended(status) => {
                return Err(format!("the program ended its process ({status})"));
            }
            Turn::Spoke => {
                let n = channel.read(&mut buffer).map_err(fault)?;
                open = n > 0;
                incoming.extend_from_slice(&buffer[..n]);
                while let Some((kind, text)) = take_frame(&mut incoming, &nonce)? {
                    match kind {
                        ANSWER => return String::from_utf8(text).map_err(|e| e.to_string()),
                        ENDED => running = running.saturating_sub(1),
                        _ => running += 1,
                    }
                    // A start while a program runs gives no more time.
                    if running == 0 {
                        program = None;
                    } else {
                        program.get_or_insert_with(|| end_of("program", PROGRAM));
                    }
                }
            }
        }
        group.keep_limits([&program, &whole])?;
    }
}

fn send(channel: &mut UnixStream, nonce: &Nonce, kind: u8, text: &[u8]) -> io::Result<()> {
    let mut frame = Vec::with_capacity(HEAD + text.len());
    frame.extend_from_slice(nonce);
    frame.push(kind);
    frame.extend_from_slice(&(text.len() as u64).to_le_bytes());
    frame.extend_from_slice(text);
    channel.write_all(&frame)
}

const HEAD: usize = 16 + 1 + 8;

fn head(bytes: &[u8; HEAD]) -> (Nonce, u8, usize) {
    let (mut nonce, mut length) = ([0; 16], [0; 8]);
    nonce.copy_from_slice(&bytes[..16]);
    length.copy_from_slice(&bytes[17..]);
    (nonce, bytes[16], u64::from_le_bytes(length) as usize)
}

/// The first frame, once it is complete. Only the worker knows the nonce.
fn take_frame(incoming: &mut Vec<u8>, nonce: &Nonce) -> Result<Option<(u8, Vec<u8>)>, String> {
    if incoming.iter().zip(nonce).any(|(a, b)| a != b) {
        return Err("the program wrote to the channel of the worker".into());
    }
    let Some(bytes) = incoming.first_chunk() else {
        return Ok(None);
    };
    let (_, kind, length) = head(bytes);
    let end = HEAD.saturating_add(length);
    if incoming.len() < end {
        return Ok(None);
    }
    let text = incoming[HEAD..end].to_vec();
    incoming.drain(..end);
    Ok(Some((kind, text)))
}

/// The request that this process works on, when it is a worker.
static CURRENT: Mutex<Option<(UnixStream, Nonce)>> = Mutex::new(None);

fn tell_server(kind: u8) {
    if let Ok(Some((channel, nonce))) = CURRENT.lock().as_deref_mut() {
        let _ = send(channel, nonce, kind, &[]);
    }
}

/// Call this right before a program starts. The limit of a program counts for the rest of the
/// request.
pub fn program_starts() {
    tell_server(STARTED);
}

/// A program runs while this value lives, and the limit of a program counts for this time only.
#[must_use]
pub struct Running(());

impl Running {
    pub fn start() -> Self {
        program_starts();
        Running(())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        tell_server(ENDED);
    }
}

static FILES: OnceLock<PathBuf> = OnceLock::new();

/// The folder for the files of this process, when it is a worker. It is removed when the worker is
/// stopped, too.
pub fn files() -> Option<&'static Path> {
    FILES.get().map(PathBuf::as_path)
}

/// The main loop of a worker: answers requests until the server is gone.
pub fn serve(mut answer: impl FnMut(&str) -> String) -> io::Result<()> {
    let mut channel = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    // SAFETY: replaces the standard input, which this process has not read.
    if unsafe { dup2(File::open("/dev/null")?.as_raw_fd(), 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let end = || {
        if let Some(files) = files() {
            let _ = fs::remove_dir_all(files);
        }
        // SAFETY: the group holds this worker and what it started.
        unsafe { kill(0, SIGKILL) }
    };
    let server = std::env::args().nth(2).unwrap_or_default();
    let own = own_folder().map_err(io::Error::other)?;
    let given = std::env::args_os().nth(3).map(PathBuf::from);
    // The name that `Scratch` gives to a folder of the server.
    let is_from_server = |given: &PathBuf| {
        let name = given.file_name().and_then(|name| name.to_str());
        let number = name.and_then(|name| name.strip_prefix(&server)?.strip_prefix('-'));
        given.parent() == Some(&own) && number.is_some_and(|n| n.parse::<u64>().is_ok())
    };
    let given = given.filter(is_from_server);
    let served = move || server == parent_id().to_string();
    let Some(given) = given.filter(|_| served()) else {
        return Err(io::Error::other("only a server starts a worker"));
    };
    FILES.get_or_init(|| given);
    thread::spawn(move || {
        while served() {
            thread::sleep(TICK);
        }
        end()
    });
    let mut bytes = [0; HEAD];
    loop {
        match channel.read_exact(&mut bytes) {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                end();
                return Ok(());
            }
            read => read?,
        }
        let (nonce, _, length) = head(&bytes);
        let mut request = vec![0; length];
        channel.read_exact(&mut request)?;
        let request = String::from_utf8(request).map_err(io::Error::other)?;
        let work_on = |request| *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = request;
        work_on(Some((channel.try_clone()?, nonce)));
        let text = answer(&request);
        work_on(None);
        io::stdout().flush()?;
        // SAFETY: a null stream means every stream of the C library.
        unsafe { fflush(std::ptr::null_mut()) };
        send(&mut channel, &nonce, ANSWER, text.as_bytes())?;
    }
}

/// Only called in disposable workers, after loading and checking the program.
pub fn sandbox_limits() -> Result<(), String> {
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    return Err("sandbox resource accounting unavailable".into());
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        if memory_of_group(std::process::id()) == 0 {
            return Err("sandbox memory accounting unavailable".into());
        }
        // CPU accounting starts at process creation. Exclude completed compiler work.
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
        // SAFETY: getrusage initializes the supplied record on success.
        let usage = unsafe {
            if libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error().to_string());
            }
            usage.assume_init()
        };
        let seconds = (usage.ru_utime.tv_sec + usage.ru_stime.tv_sec + 4) as libc::rlim_t;
        let limit = |kind, value| {
            let bounds = libc::rlimit {
                rlim_cur: value,
                rlim_max: value,
            };
            // SAFETY: the record lives throughout this call on the current process.
            if unsafe { libc::setrlimit(kind, &bounds) } != 0 {
                return Err(format!(
                    "sandbox quota unavailable: {}",
                    io::Error::last_os_error()
                ));
            }
            Ok(())
        };
        limit(libc::RLIMIT_CPU, seconds)?;
        #[cfg(target_os = "linux")]
        limit(libc::RLIMIT_AS, MEMORY as libc::rlim_t)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a worker sends, each word after a pause in milliseconds.
    type Words = &'static [(u64, u8)];

    /// Starts for 4 s without a pause as long as `TICK`, and then the answer.
    const DENSE: [(u64, u8); 201] = {
        let mut words = [(20, STARTED); 201];
        words[200].1 = ANSWER;
        words
    };

    /// How a request ends when the worker sends `words`.
    fn outcome(words: Words) -> Result<String, String> {
        let mut process = Command::new("sleep");
        process.arg("30");
        let mut group = Group::start(process, Stdio::null(), Scratch::new().unwrap()).unwrap();
        let (mut channel, mut worker) = UnixStream::pair().unwrap();
        thread::scope(|scope| {
            scope.spawn(move || {
                let mut bytes = [0; HEAD];
                worker.read_exact(&mut bytes).unwrap();
                let (nonce, ..) = head(&bytes);
                for (pause, word) in words {
                    thread::sleep(Duration::from_millis(*pause));
                    // The server has gone when it has stopped the program.
                    let _ = send(&mut worker, &nonce, *word, b"");
                }
                // A closed channel would be another way to end.
                let _ = worker.read(&mut bytes);
            });
            let result = exchange(&mut group, &mut channel, "", None);
            drop(channel);
            result
        })
    }

    #[test]
    fn each_program_of_a_request_has_a_time_limit_of_its_own() {
        // Every request ends with an answer, so a limit that is missing or too long shows as `Ok`.
        let cases: [(_, _, Words); 7] = [
            (
                "two programs that take 4 s together",
                true,
                &[
                    (0, STARTED),
                    (2000, ENDED),
                    (0, STARTED),
                    (2000, ENDED),
                    (0, ANSWER),
                ],
            ),
            (
                "work after the end of a program",
                true,
                &[(0, STARTED), (0, ENDED), (3500, ANSWER)],
            ),
            (
                "a program without an end",
                false,
                &[(0, STARTED), (4000, ANSWER)],
            ),
            (
                "an end without a start",
                false,
                &[(0, ENDED), (0, STARTED), (4000, ANSWER)],
            ),
            (
                "a start inside a start",
                false,
                &[(0, STARTED), (1500, STARTED), (2500, ANSWER)],
            ),
            ("messages without a pause", false, &DENSE),
            (
                "the end of the inner one",
                false,
                &[(0, STARTED), (0, STARTED), (0, ENDED), (4000, ANSWER)],
            ),
        ];
        let stopped = || Err("the program was stopped after 3 s".to_string());
        let wrong: Vec<_> = thread::scope(|scope| {
            let runs = cases.map(|(name, answered, words)| {
                let wanted = if answered {
                    Ok(String::new())
                } else {
                    stopped()
                };
                (name, wanted, scope.spawn(move || outcome(words)))
            });
            let ends = runs.into_iter().map(|(name, wanted, run)| {
                let found = run.join().unwrap();
                (found != wanted).then_some((name, found))
            });
            ends.flatten().collect()
        });
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}
