use crate::ast::*;
use crate::durable_sqlite::SqliteStore;
use crate::json;
use crate::runtime::{Interpreter, Value};
use crate::tier_split::{split_fullstack, SplitBundle};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread;

pub struct RunningServer {
    pub port: u16,
    pub base_url: String,
    pub bundle: SplitBundle,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl RunningServer {
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake up accept loop
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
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
    let store = SqliteStore::open(db_path)?;
    store.ensure_schema(&bundle.server_module)?;

    // Optional initial bootstrap if DB has 0 durable rows
    if bootstrap_main_if_empty {
        let mut init_interp = Interpreter::new(&bundle.server_module, 0xA10_0000_0001);
        let existing = store.load_into_world(&bundle.server_module, &mut init_interp.world)?;
        if existing == 0 {
            let has_main = bundle
                .server_module
                .items
                .iter()
                .any(|it| matches!(it, Item::Fn(f) if f.name == "main"));
            if has_main {
                let _ = init_interp.call_fn("main", &mut []);
                store.sync_from_world(&bundle.server_module, &init_interp.world)?;
            }
        }
    }

    let listener = TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| format!("failed binding 127.0.0.1:{}: {}", port, e))?;
    let actual_port = listener.local_addr().map_err(|e| e.to_string())?.port();

    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = stop.clone();
    let db_path_buf: PathBuf = db_path.to_path_buf();
    let bundle_clone = bundle.clone();
    let db_lock = Arc::new(Mutex::new(()));

    let handle = thread::spawn(move || {
        for stream_res in listener.incoming() {
            if stop_clone.load(Ordering::SeqCst) {
                break;
            }
            if let Ok(mut stream) = stream_res {
                let _guard = db_lock.lock().ok();
                let _ = handle_connection(&mut stream, &bundle_clone, &db_path_buf);
            }
        }
    });

    Ok(RunningServer {
        port: actual_port,
        base_url: format!("http://127.0.0.1:{}", actual_port),
        bundle,
        stop,
        handle: Some(handle),
    })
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
            "  RPC [id={}] POST {}/rpc/{} (secret_safe={})",
            ep.id, srv.base_url, ep.name, ep.secret_safe
        );
    }
    if let Some(h) = srv.handle {
        let _ = h.join();
    }
    Ok(())
}

fn handle_connection(
    stream: &mut TcpStream,
    bundle: &SplitBundle,
    db_path: &Path,
) -> Result<(), String> {
    let mut buf = [0u8; 16384];
    let n = stream.read(&mut buf).map_err(|e| e.to_string())?;
    if n == 0 {
        return Ok(());
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let first_line = req.lines().next().unwrap_or("");
    let parts: Vec<&str> = first_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Ok(());
    }
    let method = parts[0];
    let path = parts[1];
    let body = req.split("\r\n\r\n").nth(1).unwrap_or("").trim();

    match (method, path) {
        ("GET", "/health") => {
            let payload = format!(
                "{{\"status\":\"ok\",\"module\":{},\"durable_db\":{},\"rpc_endpoints\":{}}}",
                json::esc(&bundle.module_name),
                json::esc(&db_path.display().to_string()),
                bundle.rpc_endpoints.len()
            );
            write_http(stream, "200 OK", "application/json", payload.as_bytes())
        }
        ("GET", "/rpc_manifest.json") => write_http(
            stream,
            "200 OK",
            "application/json",
            bundle.rpc_manifest_json.as_bytes(),
        ),
        ("GET", "/client.wasm") => {
            write_http(stream, "200 OK", "application/wasm", &bundle.client_wasm)
        }
        ("GET", "/client_bridge.mjs") => write_http(
            stream,
            "200 OK",
            "text/javascript",
            bundle.client_bridge_mjs.as_bytes(),
        ),
        ("POST", p) if p.starts_with("/rpc/") => {
            let fn_name = &p[5..];
            let nums = parse_json_u64_args(body);
            let target_fn = bundle.server_module.items.iter().find_map(|it| match it {
                Item::Fn(f) if f.name == fn_name => Some(f),
                _ => None,
            });
            let Some(fdef) = target_fn else {
                let err = format!(
                    "{{\"ok\":false,\"error\":{}}}",
                    json::esc(&format!("unknown RPC endpoint '{}'", fn_name))
                );
                return write_http(stream, "404 Not Found", "application/json", err.as_bytes());
            };

            let store = SqliteStore::open(db_path)?;
            let mut interp = Interpreter::new(&bundle.server_module, 0xA10_0000_0001);
            let _ = store.load_into_world(&bundle.server_module, &mut interp.world)?;

            let mut call_args: Vec<Value> = fdef
                .params
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let raw = *nums.get(i).unwrap_or(&0);
                    match &p.ty {
                        TypeExpr::Key(tbl) => Value::Key(tbl.clone(), raw),
                        TypeExpr::I64 => Value::I64(raw as i64),
                        TypeExpr::Bool => Value::Bool(raw != 0),
                        _ => Value::U64(raw),
                    }
                })
                .collect();

            match interp.call_fn(fn_name, &mut call_args) {
                Ok(val) => {
                    let persisted = store.sync_from_world(&bundle.server_module, &interp.world)?;
                    let res_str = match val {
                        Value::U64(u) => u.to_string(),
                        Value::I64(i) => i.to_string(),
                        Value::Bool(b) => b.to_string(),
                        Value::Key(_, id) => id.to_string(),
                        other => json::esc(&other.display()),
                    };
                    let ok_json = format!(
                        "{{\"ok\":true,\"endpoint\":{},\"result\":{},\"persisted_rows\":{}}}",
                        json::esc(fn_name),
                        res_str,
                        persisted
                    );
                    write_http(stream, "200 OK", "application/json", ok_json.as_bytes())
                }
                Err(fault) => {
                    let err_json = format!(
                        "{{\"ok\":false,\"endpoint\":{},\"error\":{}}}",
                        json::esc(fn_name),
                        json::esc(&fault.display())
                    );
                    write_http(
                        stream,
                        "400 Bad Request",
                        "application/json",
                        err_json.as_bytes(),
                    )
                }
            }
        }
        _ => write_http(
            stream,
            "404 Not Found",
            "application/json",
            b"{\"error\":\"not found\"}",
        ),
    }
}

fn write_http(
    stream: &mut TcpStream,
    status: &str,
    ctype: &str,
    body: &[u8],
) -> Result<(), String> {
    let header = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        status,
        ctype,
        body.len()
    );
    stream
        .write_all(header.as_bytes())
        .map_err(|e| e.to_string())?;
    stream.write_all(body).map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())
}

fn parse_json_u64_args(body: &str) -> Vec<u64> {
    let Some(start) = body.find('[') else {
        return Vec::new();
    };
    let Some(end) = body[start..].find(']') else {
        return Vec::new();
    };
    let inner = &body[start + 1..start + end];
    inner
        .split(',')
        .filter_map(|s| s.trim().parse::<u64>().ok())
        .collect()
}
