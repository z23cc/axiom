use super::ForeignPtr;
use crate::{
    ast::Module,
    backend::jit_rt,
    runtime::{Interpreter, RuntimeFault, Value, VirtualWorld},
};
use std::{
    collections::BTreeMap,
    ffi::{c_void, CStr, CString},
};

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
}

/// Generic interpreter FFI bridge for `extern fn` calls declared by user code (`malloc`/`free`)
/// or standard library modules (`std_json`, `std_http`, `std_gguf`, `std_kv`, `std_tokenizer`).
pub(crate) fn call_extern_runtime(
    callee: &str,
    args: &[Value],
    module: &Module,
    world: &mut VirtualWorld,
    resources: &mut Resources,
) -> Option<Result<Value, RuntimeFault>> {
    let cstr_arg = |i: usize| match args.get(i) {
        Some(Value::Str(s)) => CString::new(s.as_str()).unwrap_or_default(),
        _ => CString::default(),
    };
    let str_arg = |i: usize| match args.get(i) {
        Some(Value::Str(s)) => s.clone(),
        _ => String::new(),
    };
    let u64_arg = |i: usize| args.get(i).and_then(Value::as_i128).unwrap_or(0) as u64;
    let ptr_arg = |i: usize| match args.get(i) {
        Some(Value::Ptr(p)) => p.raw(),
        _ => std::ptr::null_mut(),
    };
    let tensor_arg = |i: usize| match args.get(i) {
        Some(Value::TensorPtr(tp)) => *tp as *mut c_void,
        _ => std::ptr::null_mut(),
    };

    let res = match callee {
        "malloc" => match args {
            [Value::U64(_) | Value::I64(_)] => {
                Ok(Value::Ptr(ForeignPtr::allocate(u64_arg(0) as usize)))
            }
            _ => Err(RuntimeFault::RuntimeError(
                "invalid arguments to malloc".into(),
            )),
        },
        "free" => match args {
            [Value::Ptr(p)] => {
                p.release();
                Ok(Value::Unit)
            }
            _ => Err(RuntimeFault::RuntimeError(
                "invalid arguments to free".into(),
            )),
        },

        // ---- std_json ----
        "axiom_json_parse" => {
            let s = cstr_arg(0);
            let p = unsafe { jit_rt::axiom_json_parse(s.as_ptr()) };
            Ok(Value::Ptr(ForeignPtr::from_opaque(
                p,
                jit_rt::axiom_json_doc_drop,
            )))
        }
        "axiom_json_doc_drop" => {
            if let Some(Value::Ptr(fp)) = args.first() {
                let p = fp.take_raw();
                if !p.is_null() {
                    unsafe { jit_rt::axiom_json_doc_drop(p) };
                }
            }
            Ok(Value::Unit)
        }
        "axiom_json_doc_is_valid" => Ok(Value::U64(unsafe {
            jit_rt::axiom_json_doc_is_valid(ptr_arg(0))
        })),
        "axiom_json_doc_len" => Ok(Value::U64(unsafe {
            jit_rt::axiom_json_doc_len(ptr_arg(0))
        })),
        "axiom_json_doc_has" => {
            let k = cstr_arg(1);
            Ok(Value::U64(unsafe {
                jit_rt::axiom_json_doc_has(ptr_arg(0), k.as_ptr())
            }))
        }
        "axiom_json_doc_get_u64" => {
            let k = cstr_arg(1);
            Ok(Value::U64(unsafe {
                jit_rt::axiom_json_doc_get_u64(ptr_arg(0), k.as_ptr())
            }))
        }
        "axiom_json_doc_get_str" => {
            let k = cstr_arg(1);
            let out = unsafe {
                unsafe extern "C" {
                    fn ax_json_doc_borrow_str(
                        dp: *mut c_void,
                        key: *const std::ffi::c_char,
                    ) -> *const std::ffi::c_char;
                }
                let ptr = ax_json_doc_borrow_str(ptr_arg(0), k.as_ptr());
                if ptr.is_null() {
                    String::new()
                } else {
                    CStr::from_ptr(ptr).to_string_lossy().into_owned()
                }
            };
            Ok(Value::Str(out))
        }
        "axiom_json_doc_get_bool" => {
            let k = cstr_arg(1);
            Ok(Value::U64(unsafe {
                jit_rt::axiom_json_doc_get_bool(ptr_arg(0), k.as_ptr())
            }))
        }
        "axiom_json_get_u64" => {
            let (doc, key) = (cstr_arg(0), cstr_arg(1));
            Ok(Value::U64(unsafe {
                jit_rt::axiom_json_get_u64(doc.as_ptr(), key.as_ptr())
            }))
        }
        "axiom_json_get_str" => {
            let (doc, key) = (cstr_arg(0), cstr_arg(1));
            let text = unsafe { jit_rt::axiom_json_get_str(doc.as_ptr(), key.as_ptr()) };
            Ok(Value::Str(if text.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(text) }
                    .to_string_lossy()
                    .into_owned()
            }))
        }

        // ---- std_http ----
        "axiom_http_router_new" => {
            let p = unsafe { jit_rt::axiom_http_router_new() };
            Ok(Value::Ptr(ForeignPtr::from_opaque(
                p,
                jit_rt::axiom_http_router_drop,
            )))
        }
        "axiom_http_router_drop" => {
            if let Some(Value::Ptr(fp)) = args.first() {
                let p = fp.take_raw();
                if !p.is_null() {
                    resources.remove_router(p as usize);
                    unsafe { jit_rt::axiom_http_router_drop(p) };
                }
            }
            Ok(Value::Unit)
        }
        "axiom_http_router_route" => {
            let p = ptr_arg(0);
            let path = str_arg(1);
            let body = str_arg(2);
            resources
                .router_static_routes
                .entry(p as usize)
                .or_default()
                .push(("GET".to_string(), path.clone(), body.clone()));
            let cp = CString::new(path).unwrap_or_default();
            let cb = CString::new(body).unwrap_or_default();
            unsafe { jit_rt::axiom_http_router_route(p, cp.as_ptr(), cb.as_ptr()) };
            Ok(Value::Unit)
        }
        "axiom_http_router_route_method" => {
            let p = ptr_arg(0);
            let m = str_arg(1);
            let path = str_arg(2);
            let body = str_arg(3);
            resources
                .router_static_routes
                .entry(p as usize)
                .or_default()
                .push((m.clone(), path.clone(), body.clone()));
            let cm = CString::new(m).unwrap_or_default();
            let cp = CString::new(path).unwrap_or_default();
            let cb = CString::new(body).unwrap_or_default();
            unsafe {
                jit_rt::axiom_http_router_route_method(p, cm.as_ptr(), cp.as_ptr(), cb.as_ptr())
            };
            Ok(Value::Unit)
        }
        "axiom_http_router_route_fn" => {
            let p = ptr_arg(0) as usize;
            let m = str_arg(1);
            let path = str_arg(2);
            let handler = match args.get(3) {
                Some(Value::FnRef(name)) => name.clone(),
                _ => {
                    return Some(Err(RuntimeFault::RuntimeError(
                        "HttpRouter.route_fn expects a function name".into(),
                    )))
                }
            };
            resources.add_handler(p, m, path, handler);
            Ok(Value::Unit)
        }
        "axiom_http_router_serve" | "axiom_http_router_serve_async" => {
            let p = ptr_arg(0);
            let rp = p as usize;
            let port = u64_arg(1);
            if let Some(fn_routes) = resources.router_fn_routes.get(&rp).cloned() {
                if !fn_routes.is_empty() {
                    let static_routes = resources
                        .router_static_routes
                        .get(&rp)
                        .cloned()
                        .unwrap_or_default();
                    let mod_arc = std::sync::Arc::new(module.clone());
                    let seed = world.seed;
                    return Some(
                        serve_interpreter_dynamic_router(
                            port as u16,
                            mod_arc,
                            seed,
                            fn_routes,
                            static_routes,
                        )
                        .map(|bound| Value::U64(bound as u64)),
                    );
                }
            }
            Ok(Value::U64(unsafe {
                if callee == "axiom_http_router_serve_async" {
                    jit_rt::axiom_http_router_serve_async(p, port)
                } else {
                    jit_rt::axiom_http_router_serve(p, port)
                }
            }))
        }

        // ---- std_gguf ----
        "axiom_gguf_new" => {
            let p = unsafe { jit_rt::axiom_gguf_new() };
            Ok(Value::Ptr(ForeignPtr::from_opaque(
                p,
                jit_rt::axiom_gguf_drop,
            )))
        }
        "axiom_gguf_open" => {
            let path = cstr_arg(0);
            let p = unsafe { jit_rt::axiom_gguf_open(path.as_ptr()) };
            Ok(Value::Ptr(ForeignPtr::from_opaque(
                p,
                jit_rt::axiom_gguf_drop,
            )))
        }
        "axiom_gguf_drop" => {
            if let Some(Value::Ptr(fp)) = args.first() {
                let p = fp.take_raw();
                if !p.is_null() {
                    unsafe { jit_rt::axiom_gguf_drop(p) };
                }
            }
            Ok(Value::Unit)
        }
        "axiom_gguf_add_tensor" => {
            let nm = cstr_arg(1);
            unsafe { jit_rt::axiom_gguf_add_tensor(ptr_arg(0), nm.as_ptr(), tensor_arg(2)) };
            Ok(Value::Unit)
        }
        "axiom_gguf_add_q4_tensor" => {
            let nm = cstr_arg(1);
            unsafe { jit_rt::axiom_gguf_add_q4_tensor(ptr_arg(0), nm.as_ptr(), tensor_arg(2)) };
            Ok(Value::Unit)
        }
        "axiom_gguf_set_meta_u64" => {
            let k = cstr_arg(1);
            unsafe { jit_rt::axiom_gguf_set_meta_u64(ptr_arg(0), k.as_ptr(), u64_arg(2)) };
            Ok(Value::Unit)
        }
        "axiom_gguf_get_meta_u64" => {
            let k = cstr_arg(1);
            Ok(Value::U64(unsafe {
                jit_rt::axiom_gguf_get_meta_u64(ptr_arg(0), k.as_ptr())
            }))
        }
        "axiom_gguf_save" => {
            let path = cstr_arg(1);
            Ok(Value::U64(unsafe {
                jit_rt::axiom_gguf_save(ptr_arg(0), path.as_ptr())
            }))
        }
        "axiom_gguf_count" => Ok(Value::U64(unsafe { jit_rt::axiom_gguf_count(ptr_arg(0)) })),
        "axiom_gguf_get_tensor" => {
            let nm = cstr_arg(1);
            Ok(Value::TensorPtr(unsafe {
                jit_rt::axiom_gguf_get_tensor(ptr_arg(0), nm.as_ptr()) as usize
            }))
        }

        // ---- std_kv ----
        "axiom_kv_new" => {
            let p = unsafe { jit_rt::axiom_kv_new(u64_arg(0), u64_arg(1)) };
            Ok(Value::Ptr(ForeignPtr::from_opaque(
                p,
                jit_rt::axiom_kv_drop,
            )))
        }
        "axiom_kv_drop" => {
            if let Some(Value::Ptr(fp)) = args.first() {
                let p = fp.take_raw();
                if !p.is_null() {
                    unsafe { jit_rt::axiom_kv_drop(p) };
                }
            }
            Ok(Value::Unit)
        }
        "axiom_kv_append" => {
            unsafe { jit_rt::axiom_kv_append(ptr_arg(0), tensor_arg(1), tensor_arg(2)) };
            Ok(Value::Unit)
        }
        "axiom_kv_len" => Ok(Value::U64(unsafe { jit_rt::axiom_kv_len(ptr_arg(0)) })),
        "axiom_kv_attend" => Ok(Value::TensorPtr(unsafe {
            jit_rt::axiom_kv_attend(ptr_arg(0), tensor_arg(1)) as usize
        })),

        // ---- std_tokenizer ----
        "axiom_tokenizer_new" => {
            let p = unsafe { jit_rt::axiom_tokenizer_new() };
            Ok(Value::Ptr(ForeignPtr::from_opaque(
                p,
                jit_rt::axiom_tokenizer_drop,
            )))
        }
        "axiom_tokenizer_drop" => {
            if let Some(Value::Ptr(fp)) = args.first() {
                let p = fp.take_raw();
                if !p.is_null() {
                    unsafe { jit_rt::axiom_tokenizer_drop(p) };
                }
            }
            Ok(Value::Unit)
        }
        "axiom_tokenizer_add_token" => {
            let piece = cstr_arg(1);
            Ok(Value::U64(unsafe {
                jit_rt::axiom_tokenizer_add_token(ptr_arg(0), piece.as_ptr())
            }))
        }
        "axiom_tokenizer_vocab_size" => Ok(Value::U64(unsafe {
            jit_rt::axiom_tokenizer_vocab_size(ptr_arg(0))
        })),
        "axiom_tokenizer_encode" => {
            let text = cstr_arg(1);
            let cv = unsafe { jit_rt::axiom_tokenizer_encode(ptr_arg(0), text.as_ptr()) };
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
        "axiom_tokenizer_decode" => {
            let vid = match args.get(1) {
                Some(Value::VecHandle(id)) => *id,
                _ => usize::MAX,
            };
            let items = world.vecs.get(vid).cloned().unwrap_or_default();
            let cv = unsafe { jit_rt::axiom_vec_new() };
            for x in items {
                unsafe { jit_rt::axiom_vec_push(cv, x) };
            }
            let ptr = unsafe { jit_rt::axiom_tokenizer_decode(ptr_arg(0), cv) };
            unsafe { jit_rt::axiom_vec_drop(cv) };
            let s = if ptr.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() }
            };
            Ok(Value::Str(s))
        }
        _ => return None,
    };
    Some(res)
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
