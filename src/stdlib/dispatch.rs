use super::{Handle, Resource};
use crate::{
    ast::Module,
    backend::jit_rt,
    runtime::{Interpreter, RuntimeFault, Value, VirtualWorld},
};
use std::{
    collections::BTreeMap,
    ffi::{c_void, CStr, CString},
};

// Json.get_* uses the same fast field scanner on all execution paths.
// The compiler's protocol parser lives in util::json.
pub(crate) fn json_field(method: &str, args: &[Value]) -> Value {
    let arg = |i: usize| match args.get(i) {
        Some(Value::Str(s)) => CString::new(s.as_str()).unwrap_or_default(),
        _ => CString::default(),
    };
    let (doc, key) = (arg(0), arg(1));
    if method == "get_u64" {
        return Value::U64(unsafe { jit_rt::axiom_json_get_u64(doc.as_ptr(), key.as_ptr()) });
    }
    let text = unsafe { jit_rt::axiom_json_get_str(doc.as_ptr(), key.as_ptr()) };
    Value::Str(if text.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    })
}

#[derive(Default)]
pub(crate) struct Resources {
    router_static_routes: BTreeMap<usize, Vec<(String, String, String)>>,
    router_fn_routes: BTreeMap<usize, Vec<(String, String, String)>>,
}

impl Resources {
    pub(crate) fn add_handler(
        &mut self,
        router: usize,
        method: String,
        path: String,
        handler: String,
    ) {
        self.router_fn_routes
            .entry(router)
            .or_default()
            .push((method, path, handler));
    }
    pub(crate) fn remove_router(&mut self, router: usize) {
        self.router_static_routes.remove(&router);
        self.router_fn_routes.remove(&router);
    }
    pub(crate) fn invoke(
        &mut self,
        handle: &Handle,
        method: &str,
        eval_args: &[Value],
        module: &Module,
        world: &mut VirtualWorld,
    ) -> Result<Value, RuntimeFault> {
        let rp = handle.addr();
        let p = rp as *mut c_void;
        match handle.kind() {
            Resource::KvCache => match method {
                "append" => {
                    let kt = match eval_args.first() {
                        Some(Value::TensorPtr(tp)) => *tp as *mut c_void,
                        _ => std::ptr::null_mut(),
                    };
                    let vt = match eval_args.get(1) {
                        Some(Value::TensorPtr(tp)) => *tp as *mut c_void,
                        _ => std::ptr::null_mut(),
                    };
                    unsafe { jit_rt::axiom_kv_append(p, kt, vt) };
                    Ok(Value::Unit)
                }
                "len" => Ok(Value::U64(unsafe { jit_rt::axiom_kv_len(p) })),
                "attend" => {
                    let qt = match eval_args.first() {
                        Some(Value::TensorPtr(tp)) => *tp as *mut c_void,
                        _ => std::ptr::null_mut(),
                    };
                    Ok(Value::TensorPtr(unsafe {
                        jit_rt::axiom_kv_attend(p, qt) as usize
                    }))
                }
                _ => Err(RuntimeFault::RuntimeError(format!(
                    "unknown KvCache method '{}'",
                    method
                ))),
            },
            Resource::HttpRouter => match method {
                "route" => {
                    let path = match eval_args.first() {
                        Some(Value::Str(s)) => s.as_str(),
                        _ => "/",
                    };
                    let body = match eval_args.get(1) {
                        Some(Value::Str(s)) => s.as_str(),
                        _ => "",
                    };
                    self.router_static_routes.entry(rp).or_default().push((
                        "GET".to_string(),
                        path.to_string(),
                        body.to_string(),
                    ));
                    let cp = CString::new(path).unwrap_or_default();
                    let cb = CString::new(body).unwrap_or_default();
                    unsafe { jit_rt::axiom_http_router_route(p, cp.as_ptr(), cb.as_ptr()) };
                    Ok(Value::Unit)
                }
                "route_method" => {
                    let m = match eval_args.first() {
                        Some(Value::Str(s)) => s.as_str(),
                        _ => "GET",
                    };
                    let path = match eval_args.get(1) {
                        Some(Value::Str(s)) => s.as_str(),
                        _ => "/",
                    };
                    let body = match eval_args.get(2) {
                        Some(Value::Str(s)) => s.as_str(),
                        _ => "",
                    };
                    self.router_static_routes.entry(rp).or_default().push((
                        m.to_string(),
                        path.to_string(),
                        body.to_string(),
                    ));
                    let cm = CString::new(m).unwrap_or_default();
                    let cp = CString::new(path).unwrap_or_default();
                    let cb = CString::new(body).unwrap_or_default();
                    unsafe {
                        jit_rt::axiom_http_router_route_method(
                            p,
                            cm.as_ptr(),
                            cp.as_ptr(),
                            cb.as_ptr(),
                        )
                    };
                    Ok(Value::Unit)
                }
                "serve" | "serve_async" => {
                    let port = eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                    if let Some(fn_routes) = self.router_fn_routes.get(&rp).cloned() {
                        if !fn_routes.is_empty() {
                            let static_routes = self
                                .router_static_routes
                                .get(&rp)
                                .cloned()
                                .unwrap_or_default();
                            let mod_arc = std::sync::Arc::new(module.clone());
                            let seed = world.seed;
                            let bound = serve_interpreter_dynamic_router(
                                port as u16,
                                mod_arc,
                                seed,
                                fn_routes,
                                static_routes,
                            )?;
                            return Ok(Value::U64(bound as u64));
                        }
                    }
                    Ok(Value::U64(unsafe {
                        if method == "serve_async" {
                            jit_rt::axiom_http_router_serve_async(p, port)
                        } else {
                            jit_rt::axiom_http_router_serve(p, port)
                        }
                    }))
                }
                _ => Err(RuntimeFault::RuntimeError(format!(
                    "unknown HttpRouter method '{}'",
                    method
                ))),
            },
            Resource::Gguf => match method {
                "add_tensor" => {
                    let nm = match eval_args.first() {
                        Some(Value::Str(s)) => s.as_str(),
                        _ => "w",
                    };
                    let tp = match eval_args.get(1) {
                        Some(Value::TensorPtr(t)) => *t as *mut c_void,
                        _ => std::ptr::null_mut(),
                    };
                    let cnm = CString::new(nm).unwrap_or_default();
                    unsafe { jit_rt::axiom_gguf_add_tensor(p, cnm.as_ptr(), tp) };
                    Ok(Value::Unit)
                }
                "add_q4_tensor" => {
                    let nm = match eval_args.first() {
                        Some(Value::Str(s)) => s.as_str(),
                        _ => "w",
                    };
                    let tp = match eval_args.get(1) {
                        Some(Value::TensorPtr(t)) => *t as *mut c_void,
                        _ => std::ptr::null_mut(),
                    };
                    let cnm = CString::new(nm).unwrap_or_default();
                    unsafe { jit_rt::axiom_gguf_add_q4_tensor(p, cnm.as_ptr(), tp) };
                    Ok(Value::Unit)
                }
                "set_meta_u64" => {
                    let k = match eval_args.first() {
                        Some(Value::Str(s)) => s.as_str(),
                        _ => "",
                    };
                    let v = eval_args.get(1).and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                    let ck = CString::new(k).unwrap_or_default();
                    unsafe { jit_rt::axiom_gguf_set_meta_u64(p, ck.as_ptr(), v) };
                    Ok(Value::Unit)
                }
                "get_meta_u64" => {
                    let k = match eval_args.first() {
                        Some(Value::Str(s)) => s.as_str(),
                        _ => "",
                    };
                    let ck = CString::new(k).unwrap_or_default();
                    Ok(Value::U64(unsafe {
                        jit_rt::axiom_gguf_get_meta_u64(p, ck.as_ptr())
                    }))
                }
                "save" => {
                    let path = match eval_args.first() {
                        Some(Value::Str(s)) => s.as_str(),
                        _ => "",
                    };
                    let cp = CString::new(path).unwrap_or_default();
                    let ok = unsafe { jit_rt::axiom_gguf_save(p, cp.as_ptr()) };
                    Ok(Value::Bool(ok != 0))
                }
                "count" => Ok(Value::U64(unsafe { jit_rt::axiom_gguf_count(p) })),
                "get_tensor" => {
                    let nm = match eval_args.first() {
                        Some(Value::Str(s)) => s.as_str(),
                        _ => "",
                    };
                    let cnm = CString::new(nm).unwrap_or_default();
                    Ok(Value::TensorPtr(unsafe {
                        jit_rt::axiom_gguf_get_tensor(p, cnm.as_ptr()) as usize
                    }))
                }
                _ => Err(RuntimeFault::RuntimeError(format!(
                    "unknown Gguf method '{}'",
                    method
                ))),
            },
            Resource::JsonDoc => match method {
                "is_valid" => Ok(Value::Bool(unsafe {
                    jit_rt::axiom_json_doc_is_valid(p) != 0
                })),
                "len" => Ok(Value::U64(unsafe { jit_rt::axiom_json_doc_len(p) })),
                "has" => {
                    let key = match eval_args.first() {
                        Some(Value::Str(s)) => s.as_str(),
                        _ => "",
                    };
                    let ck = CString::new(key).unwrap_or_default();
                    Ok(Value::Bool(unsafe {
                        jit_rt::axiom_json_doc_has(p, ck.as_ptr()) != 0
                    }))
                }
                "get_u64" => {
                    let key = match eval_args.first() {
                        Some(Value::Str(s)) => s.as_str(),
                        _ => "",
                    };
                    let ck = CString::new(key).unwrap_or_default();
                    Ok(Value::U64(unsafe {
                        jit_rt::axiom_json_doc_get_u64(p, ck.as_ptr())
                    }))
                }
                "get_str" => {
                    let key = match eval_args.first() {
                        Some(Value::Str(s)) => s.as_str(),
                        _ => "",
                    };
                    let ck = CString::new(key).unwrap_or_default();
                    let out = unsafe {
                        // Copy directly into Rust storage while the document is live.
                        unsafe extern "C" {
                            fn ax_json_doc_borrow_str(
                                dp: *mut c_void,
                                key: *const std::ffi::c_char,
                            ) -> *const std::ffi::c_char;
                        }
                        let ptr = ax_json_doc_borrow_str(p, ck.as_ptr());
                        if ptr.is_null() {
                            String::new()
                        } else {
                            CStr::from_ptr(ptr).to_string_lossy().into_owned()
                        }
                    };
                    Ok(Value::Str(out))
                }
                "get_bool" => {
                    let key = match eval_args.first() {
                        Some(Value::Str(s)) => s.as_str(),
                        _ => "",
                    };
                    let ck = CString::new(key).unwrap_or_default();
                    Ok(Value::Bool(unsafe {
                        jit_rt::axiom_json_doc_get_bool(p, ck.as_ptr()) != 0
                    }))
                }
                _ => Err(RuntimeFault::RuntimeError(format!(
                    "unknown JsonDoc method {}",
                    method
                ))),
            },
            Resource::Tokenizer => match method {
                "add_token" => {
                    let piece = match eval_args.first() {
                        Some(Value::Str(s)) => s.as_str(),
                        _ => "",
                    };
                    let cp = CString::new(piece).unwrap_or_default();
                    Ok(Value::U64(unsafe {
                        jit_rt::axiom_tokenizer_add_token(p, cp.as_ptr())
                    }))
                }
                "vocab_size" => Ok(Value::U64(unsafe { jit_rt::axiom_tokenizer_vocab_size(p) })),
                "encode" => {
                    let text = match eval_args.first() {
                        Some(Value::Str(s)) => s.as_str(),
                        _ => "",
                    };
                    let ct = CString::new(text).unwrap_or_default();
                    let cv = unsafe { jit_rt::axiom_tokenizer_encode(p, ct.as_ptr()) };
                    let n = unsafe { jit_rt::axiom_vec_len(cv) };
                    let mut out_v = Vec::with_capacity(n as usize);
                    for i in 0..n {
                        out_v.push(unsafe { jit_rt::axiom_vec_get_unchecked(cv, i) });
                    }
                    unsafe { jit_rt::axiom_vec_drop(cv) };
                    let vid = world.vecs.len();
                    world.vecs.push(out_v);
                    Ok(Value::VecHandle(vid))
                }
                "decode" => {
                    let vid = match eval_args.first() {
                        Some(Value::VecHandle(id)) => *id,
                        _ => usize::MAX,
                    };
                    let items = world.vecs.get(vid).cloned().unwrap_or_default();
                    let cv = unsafe { jit_rt::axiom_vec_new() };
                    for x in items {
                        unsafe { jit_rt::axiom_vec_push(cv, x) };
                    }
                    let ptr = unsafe { jit_rt::axiom_tokenizer_decode(p, cv) };
                    unsafe { jit_rt::axiom_vec_drop(cv) };
                    let s = if ptr.is_null() {
                        String::new()
                    } else {
                        unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() }
                    };
                    Ok(Value::Str(s))
                }
                _ => Err(RuntimeFault::RuntimeError(format!(
                    "unknown Tokenizer method '{}'",
                    method
                ))),
            },
        }
    }
}

fn match_http_route_pattern(pattern: &str, req_path: &str) -> Option<String> {
    let clean_path = req_path.split('?').next().unwrap_or(req_path);
    let pat_segs: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let req_segs: Vec<&str> = clean_path.split('/').filter(|s| !s.is_empty()).collect();
    if pat_segs.len() != req_segs.len() {
        return None;
    }
    let mut param = String::new();
    for (ps, rs) in pat_segs.iter().zip(req_segs.iter()) {
        if ps.starts_with(':') {
            param = (*rs).to_string();
        } else if ps != rs {
            return None;
        }
    }
    Some(param)
}

fn serve_interpreter_dynamic_router(
    port: u16,
    module: std::sync::Arc<Module>,
    seed: u64,
    fn_routes: Vec<(String, String, String)>,
    static_routes: Vec<(String, String, String)>,
) -> Result<u16, RuntimeFault> {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind(("127.0.0.1", port)).map_err(|e| {
        RuntimeFault::RuntimeError(format!("HttpRouter bind 127.0.0.1:{} failed: {}", port, e))
    })?;
    let bound_port = listener
        .local_addr()
        .map_err(|e| RuntimeFault::RuntimeError(format!("local_addr failed: {}", e)))?
        .port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(500)));
            let mut buf = vec![0u8; 8192];
            let n = match stream.read(&mut buf) {
                Ok(n) if n > 0 => n,
                _ => continue,
            };
            let req = String::from_utf8_lossy(&buf[..n]);
            let (head, body_part) = req.split_once("\r\n\r\n").unwrap_or((&req, ""));
            let first_line = head.lines().next().unwrap_or("");
            let mut parts = first_line.split_whitespace();
            let method = parts.next().unwrap_or("GET");
            let path = parts.next().unwrap_or("/");
            let body = body_part.to_string();

            let mut resp_status = "404 Not Found";
            let mut resp_body = "not found".to_string();

            for (rm, pat, hname) in &fn_routes {
                if rm == "*" || rm == method {
                    if let Some(param) = match_http_route_pattern(pat, path) {
                        let mut interp = Interpreter::new(&module, seed);
                        let mut call_args = vec![Value::Str(param), Value::Str(body.clone())];
                        match interp.call_fn(hname, &mut call_args) {
                            Ok(Value::Str(s)) => {
                                resp_status = "200 OK";
                                resp_body = s;
                            }
                            Ok(other) => {
                                resp_status = "200 OK";
                                resp_body = other.display();
                            }
                            Err(e) => {
                                resp_status = "500 Internal Server Error";
                                resp_body = e.display();
                            }
                        }
                        break;
                    }
                }
            }
            if resp_status == "404 Not Found" {
                for (rm, pat, sbody) in &static_routes {
                    if (rm == "*" || rm == method) && match_http_route_pattern(pat, path).is_some()
                    {
                        resp_status = "200 OK";
                        resp_body = sbody.replace(":body", &body);
                        break;
                    }
                }
            }
            let http = format!(
                "HTTP/1.1 {}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_status,
                resp_body.len(),
                resp_body
            );
            let _ = stream.write_all(http.as_bytes());
        }
    });
    Ok(bound_port)
}
