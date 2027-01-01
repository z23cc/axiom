use crate::ast::*;
use crate::durable_sqlite::{Access, Codec, Snapshot, SqliteStore, validate_module_schema};
use crate::fmt;
use crate::json;
use crate::runtime::{Interpreter, RuntimeFault, Value};
use crate::tier_split::{RpcEndpoint, SplitBundle, split_fullstack};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_HEAD_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
/// For a whole request, because a client keeps one of the threads until then.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(5);
/// The number of connections that are served at a time. The others wait.
const THREADS: usize = 32;

pub struct RunningServer {
    pub port: u16,
    pub base_url: String,
    pub bundle: SplitBundle,
    stop: Arc<AtomicBool>,
    accepts: thread::JoinHandle<()>,
}

impl RunningServer {
    pub fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        // The thread looks at `stop` after the next connection.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        let _ = self.accepts.join();
    }
}

/// Start a live Axiom Full-Stack HTTP/RPC Server backed by real ACID SQLite!
/// Serves `/client.wasm`, `/client_bridge.mjs`, `/rpc_manifest.json`, `/health`, and `POST /rpc/<fn>`.
pub fn start_server_background(
    m: &Module,
    db_path: &Path,
    port: u16,
    bootstrap_main_if_empty: bool,
) -> Result<RunningServer, String> {
    let bundle = split_fullstack(m)?;
    // Before the database is opened, which creates the file.
    validate_module_schema(&bundle.server_module)?;
    let store = SqliteStore::open(db_path)?;
    fill_database(&store, &bundle.server_module, bootstrap_main_if_empty)?;

    let listener = TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| format!("failed binding 127.0.0.1:{}: {}", port, e))?;
    let actual_port = listener.local_addr().map_err(|e| e.to_string())?.port();

    let service = Arc::new(Service {
        module: with_refinement_checks(&bundle.server_module),
        bundle: bundle.clone(),
        db_path: db_path.to_path_buf(),
        turn: Mutex::new(()),
    });
    let cannot_start = |e| format!("cannot start the server: {e}");
    // Without a buffer, so that a connection is accepted only when a thread takes the one before.
    let (give, take) = mpsc::sync_channel::<TcpStream>(0);
    let take = Arc::new(Mutex::new(take));
    // They end when `give` is dropped, also if one of them cannot start.
    let mut threads = Vec::new();
    for _ in 0..THREADS {
        let (take, service) = (take.clone(), service.clone());
        let answer = move || loop {
            let next = (take.lock().unwrap_or_else(PoisonError::into_inner)).recv();
            let Ok(mut stream) = next else { break };
            handle_connection(&mut stream, &service);
        };
        threads.push((crate::parser::pass_thread().spawn(answer)).map_err(cannot_start)?);
    }

    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let accept = move || {
        for stream in listener.incoming() {
            if stopped.load(Ordering::SeqCst) {
                break;
            }
            match stream {
                Ok(stream) => give.send(stream).expect("a thread waits for connections"),
                Err(e) => {
                    eprintln!("serve: cannot accept a connection: {e}");
                    // Without free file descriptors the next accept fails at once too.
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
        drop(give);
        for thread in threads {
            let _ = thread.join();
        }
    };
    Ok(RunningServer {
        port: actual_port,
        base_url: format!("http://127.0.0.1:{}", actual_port),
        bundle,
        stop,
        accepts: thread::Builder::new().spawn(accept).map_err(cannot_start)?,
    })
}

/// Creates or checks the tables and reads all rows once, so that a server never starts on data it
/// cannot read. If there are none and `bootstrap` is set, stores what `main` inserts. All of it is
/// one transaction: after an error the database is as it was.
fn fill_database(store: &SqliteStore, m: &Module, bootstrap: bool) -> Result<(), String> {
    let has_main = m
        .items
        .iter()
        .any(|it| matches!(it, Item::Fn(f) if f.name == "main"));
    let mut interp = live_interpreter(m)?;
    store.with_schema(m, || {
        let loaded = store.load(m, &mut interp.world)?;
        if !(bootstrap && has_main) || loaded.row_count() > 0 {
            return Ok(());
        }
        interp.call_fn("main", &mut []).map_err(|fault| {
            format!(
                "`main` failed to fill the empty database, nothing was stored: {}",
                fault.display()
            )
        })?;
        store.write_changes(m, &interp.world, &loaded).map(|_| ())
    })
}

/// What the server threads need to answer requests.
struct Service {
    bundle: SplitBundle,
    /// The server module of `bundle`, what it uses of the standard library, and a function for each
    /// `where` of a type.
    module: Module,
    db_path: PathBuf,
    /// Held by the endpoint that runs. One at a time, so that none waits for the database, and only
    /// one has its arguments in memory, which can be much larger than their text.
    turn: Mutex<()>,
}

/// Whether `alias` is only another name, without a `where`.
fn is_plain(alias: &RefinementTypeDef) -> bool {
    matches!(alias.predicate, Expr::BoolLit(true, _))
}

fn refinement_fn(alias: &str) -> String {
    format!("__axiom_where_{alias}")
}

/// `m`, linked with the standard library, which has the conditions of `u32` and the like, and with
/// a function `fn(self: Base) -> bool` for the condition of each refinement type. The proofs take
/// these conditions as true for every parameter, so a request has to satisfy them.
fn with_refinement_checks(m: &Module) -> Module {
    let m = crate::stdlib::with_referenced_stdlib(m);
    let mut out = m.clone().into_owned();
    for item in &m.items {
        let Item::TypeAlias(alias) = item else {
            continue;
        };
        if is_plain(alias) {
            continue;
        }
        out.items.push(Item::Fn(FnDef {
            tier: Tier::Server,
            reactive: false,
            memo: false,
            fast_math: false,
            is_drop_glue: false,
            is_priv: false,
            origin_module: None,
            name: refinement_fn(&alias.name),
            type_params: Vec::new(),
            type_bounds: Vec::new(),
            effect_params: Vec::new(),
            params: vec![Param {
                mode: ParamMode::Read,
                name: "self".into(),
                ty: alias.base_ty.clone(),
                span: alias.span,
            }],
            ret_ty: TypeExpr::Bool,
            uses: Vec::new(),
            fails: Vec::new(),
            requires: Vec::new(),
            ensures_bind: None,
            ensures: Vec::new(),
            decreases: None,
            body: Block {
                stmts: Vec::new(),
                tail: Some(Box::new(alias.predicate.clone())),
                span: alias.span,
            },
            span: alias.span,
        }));
    }
    out
}

/// Checks `arg` against the condition of each refinement type that `ty` goes through. The base is
/// first, because a condition can rely on the one before it.
fn check_refinements(
    interp: &mut Interpreter,
    m: &Module,
    ty: &TypeExpr,
    arg: &Value,
) -> Result<(), String> {
    let name = match ty {
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
            return check_refinements(interp, m, inner, arg);
        }
        TypeExpr::Named(name) => name,
        _ => return Ok(()),
    };
    let alias = m.items.iter().find_map(|it| match it {
        Item::TypeAlias(alias) if alias.name == *name => Some(alias),
        _ => None,
    });
    let Some(alias) = alias else {
        return Ok(());
    };
    // This ends, because Tier 0 refuses a cycle of aliases.
    check_refinements(interp, m, &alias.base_ty, arg)?;
    if is_plain(alias) {
        return Ok(());
    }
    let condition = fmt::format_expr(&alias.predicate);
    match interp.call_fn(&refinement_fn(name), &mut [arg.clone()]) {
        Ok(Value::Bool(true)) => Ok(()),
        Ok(_) => Err(format!("not a `{name}`, which needs `{condition}`")),
        Err(fault) => Err(format!(
            "cannot check `{condition}` of `{name}`: {}",
            report(&format!("`where` of `{name}`"), &fault)
        )),
    }
}

/// An interpreter with the time and the randomness of this machine. `VirtualWorld` is made for
/// simulation, where both follow from a seed.
fn live_interpreter(m: &Module) -> Result<Interpreter<'_>, String> {
    let mut seed = [0u8; 8];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut seed))
        .map_err(|e| format!("cannot read random bytes from /dev/urandom: {e}"))?;
    let mut interp = Interpreter::new(m, u64::from_ne_bytes(seed));
    interp.world.use_real_outside();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "the system clock is before 1970".to_string())?;
    // `Clock.unix_seconds()` moves the clock on before it returns it.
    interp.world.clock = now.as_secs().saturating_sub(1);
    Ok(interp)
}

pub fn serve_blocking(
    m: &Module,
    db_path: &Path,
    port: u16,
    bootstrap_main_if_empty: bool,
) -> Result<(), String> {
    let srv = start_server_background(m, db_path, port, bootstrap_main_if_empty)?;
    println!(
        "✓ Axiom Full-Stack Server listening at {} (SQLite: {})",
        srv.base_url,
        db_path.display()
    );
    println!(
        "  Wasm Client: {}/client.wasm ({} bytes)",
        srv.base_url,
        srv.bundle.client_wasm.len()
    );
    println!("  RPC Manifest: {}/rpc_manifest.json", srv.base_url);
    for ep in &srv.bundle.rpc_endpoints {
        println!(
            "  RPC POST {}/rpc/{} (from `{}`)",
            srv.base_url, ep.name, ep.client_fn
        );
    }
    let _ = srv.accepts.join();
    Ok(())
}

struct Request {
    method: String,
    path: String,
    body: Vec<u8>,
}

struct Response {
    status: &'static str,
    ctype: &'static str,
    body: Vec<u8>,
}

impl Response {
    fn json(status: &'static str, body: String) -> Self {
        Response {
            status,
            ctype: "application/json",
            body: body.into_bytes(),
        }
    }

    fn ok(ctype: &'static str, body: &[u8]) -> Self {
        Response {
            status: "200 OK",
            ctype,
            body: body.to_vec(),
        }
    }

    fn error(status: &'static str, error: &str) -> Self {
        let body = format!("{{\"ok\":false,\"error\":{}}}", json::esc(error));
        Response::json(status, body)
    }

    fn rpc_error(endpoint: &str, error: &str) -> Self {
        let body = format!(
            "{{\"ok\":false,\"endpoint\":{},\"error\":{}}}",
            json::esc(endpoint),
            json::esc(error)
        );
        Response::json("400 Bad Request", body)
    }
}

/// Serves one request. Whatever goes wrong, the client gets a reply and an internal error is
/// logged.
fn handle_connection(stream: &mut TcpStream, service: &Service) {
    let (response, read_all) = match read_request(stream) {
        Ok(None) => return,
        Ok(Some(request)) => {
            let served = catch_unwind(AssertUnwindSafe(|| respond(&request, service)));
            let served = served.unwrap_or_else(|panic| {
                let text = panic
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| panic.downcast_ref::<&str>().copied());
                Err(format!("panic: {}", text.unwrap_or("unknown")))
            });
            let response = served.unwrap_or_else(|e| {
                eprintln!("serve: {} {} failed: {e}", request.method, request.path);
                Response::error("500 Internal Server Error", "internal error")
            });
            (response, true)
        }
        Err(response) => (response, false),
    };
    if let Err(e) = write_http(stream, &response) {
        eprintln!("serve: cannot send a reply: {e}");
    } else if !read_all {
        // Closing with unread input resets the connection, and the client may lose the reply.
        discard_input(stream);
    }
}

/// Reads up to the end of the body. `None` if the client sent nothing.
fn read_request(stream: &mut TcpStream) -> Result<Option<Request>, Response> {
    let bad = |e: &str| Response::error("400 Bad Request", e);
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let mut buf = Vec::new();
    let head_len = loop {
        let end = buf.windows(4).position(|w| w == b"\r\n\r\n");
        if end.map_or(buf.len(), |end| end + 4) > MAX_HEAD_BYTES {
            return Err(Response::error(
                "431 Request Header Fields Too Large",
                "the request headers are too large",
            ));
        }
        if let Some(end) = end {
            break end;
        }
        match read_some(stream, &mut buf, deadline) {
            Ok(0) | Err(_) if buf.is_empty() => return Ok(None),
            Ok(0) => return Err(bad("the request ended inside the headers")),
            Ok(_) => {}
            Err(e) => return Err(read_error(&e)),
        }
    };
    let body = buf.split_off(head_len + 4);
    let head = std::str::from_utf8(&buf[..head_len])
        .map_err(|_| bad("the request headers are not valid UTF-8"))?;
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next().unwrap_or("").split_whitespace();
    let (Some(method), Some(path)) = (request_line.next(), request_line.next()) else {
        return Err(bad("the request line is not valid"));
    };

    let mut length = None;
    let mut wants_continue = false;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Err(bad("a header line has no colon"));
        };
        // Not ignored, because another server could read `Content-Length : 5` as a length.
        if name.is_empty() || name.contains(char::is_whitespace) {
            return Err(bad("a header name is empty or has a space"));
        }
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(Response::error(
                "501 Not Implemented",
                "Transfer-Encoding is not supported, send a Content-Length",
            ));
        } else if name.eq_ignore_ascii_case("content-length") {
            let digits = !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
            if !digits || length.is_some_and(|l| l != value) {
                return Err(bad("the Content-Length is not valid"));
            }
            length = Some(value);
        } else if name.eq_ignore_ascii_case("expect") {
            wants_continue = value.eq_ignore_ascii_case("100-continue");
        }
    }
    // A number that does not fit is too large as well.
    let length = length.map_or(0, |l| l.parse().unwrap_or(usize::MAX));
    if length > MAX_BODY_BYTES {
        return Err(Response::error(
            "413 Content Too Large",
            &format!("the body is larger than {MAX_BODY_BYTES} bytes"),
        ));
    }

    let mut request = Request {
        method: method.to_string(),
        path: path.to_string(),
        body,
    };
    if wants_continue && request.body.len() < length {
        stream
            .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
            .map_err(|e| read_error(&e))?;
    }
    while request.body.len() < length {
        match read_some(stream, &mut request.body, deadline) {
            Ok(0) => return Err(bad("the body is shorter than the Content-Length")),
            Ok(_) => {}
            Err(e) => return Err(read_error(&e)),
        }
    }
    request.body.truncate(length);
    Ok(Some(request))
}

fn read_some(
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
    deadline: Instant,
) -> std::io::Result<usize> {
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut chunk) {
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                return Ok(n);
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

fn read_error(e: &std::io::Error) -> Response {
    match e.kind() {
        // Which one a read timeout gives depends on the platform.
        ErrorKind::TimedOut | ErrorKind::WouldBlock => {
            Response::error("408 Request Timeout", "the request did not arrive in time")
        }
        _ => Response::error("400 Bad Request", &format!("cannot read the request: {e}")),
    }
}

fn discard_input(stream: &mut TcpStream) {
    let deadline = Instant::now() + Duration::from_millis(500);
    let _ = stream.shutdown(Shutdown::Write);
    let mut sink = Vec::new();
    while let Ok(1..) = read_some(stream, &mut sink, deadline) {
        sink.clear();
    }
}

/// An `Err` is a failure of the server and not of the request.
fn respond(request: &Request, service: &Service) -> Result<Response, String> {
    let bundle = &service.bundle;
    Ok(match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/health") => {
            let payload = format!(
                "{{\"status\":\"ok\",\"module\":{},\"durable_db\":{},\"rpc_endpoints\":{}}}",
                json::esc(&bundle.module_name),
                json::esc(&service.db_path.display().to_string()),
                bundle.rpc_endpoints.len()
            );
            Response::json("200 OK", payload)
        }
        ("GET", "/rpc_manifest.json") => {
            Response::ok("application/json", bundle.rpc_manifest_json.as_bytes())
        }
        ("GET", "/client.wasm") => Response::ok("application/wasm", &bundle.client_wasm),
        ("GET", "/client_bridge.mjs") => {
            Response::ok("text/javascript", bundle.client_bridge_mjs.as_bytes())
        }
        ("POST", p) if p.starts_with("/rpc/") => {
            let name = &p[5..];
            // Only these. The other functions of the server trust their caller.
            let Some(endpoint) = bundle.rpc_endpoints.iter().find(|ep| ep.name == name) else {
                return Ok(Response::error(
                    "404 Not Found",
                    &format!("unknown RPC endpoint '{name}'"),
                ));
            };
            // After a panic in another call, too: each call opens the database again.
            let _turn = (service.turn.lock()).unwrap_or_else(PoisonError::into_inner);
            match decode_args(&request.body, endpoint) {
                Ok(args) => call_rpc(endpoint, args, service)?,
                Err(e) => Response::rpc_error(name, &e),
            }
        }
        _ => Response::json("404 Not Found", "{\"error\":\"not found\"}".into()),
    })
}

/// The arguments in `{"args": [...]}`, one for each parameter of `f` and of its type. No body is
/// the same as no arguments.
fn decode_args(body: &[u8], f: &RpcEndpoint) -> Result<Vec<Value>, String> {
    let body = std::str::from_utf8(body).map_err(|_| "the body is not valid UTF-8")?;
    let parsed = if body.trim().is_empty() {
        json::Value::Array(Vec::new())
    } else {
        let request = json::parse(body).ok_or("the body is not valid JSON")?;
        match request {
            json::Value::Object(mut fields) => fields.remove("args").unwrap_or(json::Value::Null),
            _ => json::Value::Null,
        }
    };
    let args = parsed
        .as_array()
        .ok_or("the body must be an object with an array `args`")?;
    if args.len() != f.params.len() {
        return Err(format!(
            "'{}' expects {} args, got {}",
            f.name,
            f.params.len(),
            args.len()
        ));
    }
    let decode = |((p, codec), arg): ((&Param, &Codec), &json::Value)| {
        decode_arg(arg, codec).map_err(|e| format!("argument `{}` of '{}': {e}", p.name, f.name))
    };
    let params = f.params.iter().zip(&f.arg_codecs);
    params.zip(args).map(decode).collect()
}

fn decode_arg(arg: &json::Value, codec: &Codec) -> Result<Value, String> {
    use json::Value::{Bool, Number, String as Text};
    let value = match (codec, arg) {
        (Codec::U64, Number(n)) => n.parse().ok().map(Value::U64),
        (Codec::I64, Number(n)) => n.parse().ok().map(Value::I64),
        (Codec::Key(table), Number(n)) => n.parse().ok().map(|k| Value::Key(table.clone(), k)),
        (Codec::F64, Number(n)) => {
            let x = n.parse().ok().filter(|x: &f64| x.is_finite());
            x.map(Value::F64)
        }
        // JSON has no numbers for these.
        (Codec::F64, Text(s)) => match s.as_str() {
            "NaN" => Some(Value::F64(f64::NAN)),
            "Infinity" => Some(Value::F64(f64::INFINITY)),
            "-Infinity" => Some(Value::F64(f64::NEG_INFINITY)),
            _ => None,
        },
        (Codec::Bool, Bool(b)) => Some(Value::Bool(*b)),
        (Codec::Str, Text(s)) => Some(Value::Str(s.as_str().into())),
        _ => None,
    };
    value.ok_or_else(|| {
        let got = match arg {
            json::Value::Null => "null".into(),
            Bool(b) => b.to_string(),
            Number(n) => n.clone(),
            Text(_) => "a string".into(),
            json::Value::Array(_) => "an array".into(),
            json::Value::Object(_) => "an object".into(),
        };
        format!("expected {}, got {got}", codec.name())
    })
}

/// `value` as JSON, in the form that `decode_arg` and the client bridge read.
fn encode_result(value: &Value, codec: Option<&Codec>) -> Result<String, String> {
    Ok(match (codec, value) {
        (None, _) => "null".into(),
        (Some(Codec::U64), Value::U64(n)) => n.to_string(),
        (Some(Codec::I64), Value::I64(n)) => n.to_string(),
        (Some(Codec::Key(_)), Value::Key(_, k)) => k.to_string(),
        (Some(Codec::Bool), Value::Bool(b)) => b.to_string(),
        (Some(Codec::Str), Value::Str(s)) => {
            json::esc(s.as_utf8().ok_or("the result is text that is not UTF-8")?)
        }
        // The shortest text that reads as the same number.
        (Some(Codec::F64), Value::F64(x)) if x.is_finite() => format!("{x:?}"),
        (Some(Codec::F64), Value::F64(x)) if x.is_nan() => json::esc("NaN"),
        (Some(Codec::F64), Value::F64(x)) if *x > 0.0 => json::esc("Infinity"),
        (Some(Codec::F64), Value::F64(_)) => json::esc("-Infinity"),
        (Some(codec), _) => return Err(format!("the result is not of type {}", codec.name())),
    })
}

/// Runs `f` on the durable tables and stores what it changed. The reply is only written after the
/// commit.
fn call_rpc(f: &RpcEndpoint, mut args: Vec<Value>, service: &Service) -> Result<Response, String> {
    let m = &service.module;
    let mut interp = live_interpreter(m)?;
    let store = SqliteStore::open(&service.db_path)?;
    // The inner error is the client's.
    let mut run = |interp: &mut Interpreter, loaded: &mut Snapshot| {
        for arg in &mut args {
            loaded.key_to_world(arg);
        }
        for (p, arg) in f.params.iter().zip(&args) {
            if let Err(e) = check_refinements(interp, m, &p.ty, arg) {
                let e = format!("argument `{}` of '{}': {e}", p.name, f.name);
                return Ok(Err(e));
            }
        }
        // The conditions do not count towards the step limit of the handler.
        interp.world.steps = 0;
        let result = interp.call_fn(&f.name, &mut args);
        Ok::<_, String>(result.map_err(|fault| report(&f.name, &fault)))
    };

    // Before the commit, so that an error stores nothing.
    let encoded = |loaded: &Snapshot, mut result: Value| {
        loaded.keys_from_world(&mut result)?;
        encode_result(&result, f.result_codec.as_ref())
    };

    let outcome: Result<(String, usize), String> = if may_write(f, m) {
        // One transaction for all of it, so that no other program can commit in between.
        store.transaction(Access::Write, || {
            let mut loaded = store.load(m, &mut interp.world)?;
            let result = match run(&mut interp, &mut loaded)? {
                Ok(result) => result,
                Err(e) => return Ok(Err(e)),
            };
            let written = store.write_changes(m, &interp.world, &loaded)?;
            Ok(Ok((encoded(&loaded, result)?, written)))
        })?
    } else {
        let mut loaded = store.transaction(Access::Read, || store.load(m, &mut interp.world))?;
        match run(&mut interp, &mut loaded)? {
            Ok(result) => {
                if loaded.is_changed(m, &interp.world)? {
                    return Err(format!(
                        "'{}' changed a durable table that it does not declare in `uses`. Nothing was stored",
                        f.name
                    ));
                }
                Ok((encoded(&loaded, result)?, 0))
            }
            Err(e) => Err(e),
        }
    };

    Ok(match outcome {
        Ok((result, persisted)) => {
            let ok_json = format!(
                "{{\"ok\":true,\"endpoint\":{},\"result\":{},\"persisted_rows\":{}}}",
                json::esc(&f.name),
                result,
                persisted
            );
            Response::json("200 OK", ok_json)
        }
        Err(e) => Response::rpc_error(&f.name, &e),
    })
}

/// Prints `fault` of `what`, and returns the text that the client gets. The rest is code and values
/// of the server, and a value can be a `Secret`.
fn report(what: &str, fault: &RuntimeFault) -> String {
    eprintln!("serve: {what} failed: {}", fault.display());
    match fault {
        RuntimeFault::Overflow(_) => "overflow".into(),
        RuntimeFault::Underflow(_) => "underflow".into(),
        RuntimeFault::DivByZero(_) => "div_by_zero".into(),
        RuntimeFault::RequiresViolated(_) => "requires violated".into(),
        RuntimeFault::EnsuresViolated(_) => "ensures violated".into(),
        RuntimeFault::InvariantViolated(_) => "invariant violated".into(),
        RuntimeFault::DecreasesViolated(_) => "decreases violated".into(),
        RuntimeFault::AssertionFailed(_) => "assertion failed".into(),
        RuntimeFault::DeclaredFail(name, _) => format!("fail {name}"),
        RuntimeFault::StepLimitExceeded => fault.display(),
        RuntimeFault::RuntimeError(_)
        | RuntimeFault::NotSimulated(_)
        | RuntimeFault::Refused(_)
        | RuntimeFault::Exit(_)
        | RuntimeFault::ReturnFromExpr(_)
        | RuntimeFault::BreakFromExpr
        | RuntimeFault::ContinueFromExpr
        | RuntimeFault::ProgramEnded => "runtime error".into(),
    }
}

/// `uses` names a table for reading as well.
fn may_write(f: &RpcEndpoint, m: &Module) -> bool {
    m.items
        .iter()
        .any(|it| matches!(it, Item::Table(t) if t.durable && f.uses.contains(&t.name)))
}

fn write_http(stream: &mut TcpStream, response: &Response) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        response.status,
        response.ctype,
        response.body.len()
    );
    stream.set_write_timeout(Some(RESPONSE_TIMEOUT))?;
    stream.write_all(header.as_bytes())?;
    stream.write_all(&response.body)?;
    stream.flush()
}
