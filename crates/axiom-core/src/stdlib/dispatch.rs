use super::ForeignPtr;
use crate::{
    ast::Module,
    backend::jit_rt,
    runtime::{
        Interpreter, RuntimeFault, Text, Value, VirtualWorld,
        interpreter::{ThreadWork, checked},
    },
};
use std::{
    ffi::{c_char, c_void},
    io::Write,
    sync::Arc,
};

unsafe extern "C" {
    fn strdup(s: *const c_char) -> *mut c_char;
}

#[derive(Default)]
pub(crate) struct Resources {
    /// The program, as the handlers of its routers have it.
    module: Option<Arc<Module>>,
}

/// A function of the program that answers the requests of a route.
struct RouteHandler {
    module: Arc<Module>,
    name: String,
    seed: u64,
}

impl RouteHandler {
    /// Calls the function in a world of its own.
    fn answer(&self, param: Text, body: Text) -> Result<Text, String> {
        let mut interp = Interpreter::new(&self.module, self.seed);
        interp.world.use_real_outside();
        interp.of_handler = true;
        match interp.call_fn(&self.name, &mut [Value::Str(param), Value::Str(body)]) {
            Ok(Value::Str(reply)) => Ok(reply),
            Ok(other) => Ok(other.display().into()),
            Err(fault) => Err(fault.display()),
        }
    }

    /// # Safety
    /// `handler` is a `RouteHandler`, and `param` and `body` are strings with a NUL at their end.
    unsafe extern "C" fn call(
        handler: *mut c_void,
        param: *const c_char,
        body: *const c_char,
    ) -> *mut c_char {
        unsafe {
            let handler = &*handler.cast::<RouteHandler>();
            let (param, body) = (Text::copy_of(param), Text::copy_of(body));
            let work = ThreadWork::of_this_thread().without_arena();
            // The threads of the server have a small stack.
            let reply = std::thread::scope(|scope| {
                let thread = crate::parser::pass_thread()
                    .spawn_scoped(scope, || {
                        work.give_to_this_thread();
                        handler.answer(param, body)
                    })
                    .map_err(|e| format!("no thread: {e}"))?;
                thread
                    .join()
                    .unwrap_or_else(|_| Err("internal error".into()))
            });
            match reply {
                Ok(reply) => strdup(reply.as_ptr()),
                Err(fault) => {
                    // Nobody may read stderr any more, and a panic cannot leave this function.
                    let _ = writeln!(
                        std::io::stderr(),
                        "HttpRouter handler '{}': {fault}",
                        handler.name
                    );
                    std::ptr::null_mut()
                }
            }
        }
    }

    /// # Safety
    /// `handler` comes from `Box::into_raw`, and nothing uses it any more.
    unsafe extern "C" fn drop(handler: *mut c_void) {
        unsafe {
            std::mem::drop(Box::from_raw(handler.cast::<RouteHandler>()));
        }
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
        Some(Value::Str(s)) => s.clone(),
        _ => Text::default(),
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
    let owned = |p, drop| Value::Ptr(ForeignPtr::from_opaque(p, drop));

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
        "abs" | "labs" => {
            let n = args.first().and_then(Value::as_i128).unwrap_or(0);
            Ok(Value::I64(n.unsigned_abs() as i64))
        }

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
        // A borrowed document can survive a vector slot replacement. All aliases
        // observe the same emptied ForeignPtr; never treat it as an empty document.
        op if op.starts_with("axiom_json_doc_") && ptr_arg(0).is_null() => Err(
            RuntimeFault::RuntimeError("JsonDoc is no longer live".into()),
        ),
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
                Text::copy_of(ax_json_doc_borrow_str(ptr_arg(0), k.as_ptr()))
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
            Ok(Value::Str(unsafe { Text::copy_of(text) }))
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
                    unsafe { jit_rt::axiom_http_router_drop(p) };
                }
            }
            Ok(Value::Unit)
        }
        "axiom_http_router_route" => {
            let (path, body) = (cstr_arg(1), cstr_arg(2));
            unsafe { jit_rt::axiom_http_router_route(ptr_arg(0), path.as_ptr(), body.as_ptr()) };
            Ok(Value::Unit)
        }
        "axiom_http_router_route_method" => {
            let (method, path, body) = (cstr_arg(1), cstr_arg(2), cstr_arg(3));
            unsafe {
                jit_rt::axiom_http_router_route_method(
                    ptr_arg(0),
                    method.as_ptr(),
                    path.as_ptr(),
                    body.as_ptr(),
                )
            };
            Ok(Value::Unit)
        }
        "axiom_http_router_route_fn" => {
            let (method, path) = (cstr_arg(1), cstr_arg(2));
            let Some(Value::FnRef(name)) = args.get(3) else {
                return Some(Err(RuntimeFault::RuntimeError(
                    "HttpRouter.route_fn expects a function name".into(),
                )));
            };
            let program = resources
                .module
                .get_or_insert_with(|| Arc::new(module.clone()));
            let handler = Box::new(RouteHandler {
                module: program.clone(),
                name: name.clone(),
                seed: world.seed,
            });
            unsafe {
                jit_rt::axiom_http_router_route_host(
                    ptr_arg(0),
                    method.as_ptr(),
                    path.as_ptr(),
                    RouteHandler::call,
                    RouteHandler::drop,
                    Box::into_raw(handler).cast(),
                )
            };
            Ok(Value::Unit)
        }
        "axiom_http_router_serve" | "axiom_http_router_serve_async" => {
            if !world.outside.is_real() {
                return Some(Err(RuntimeFault::NotSimulated(
                    "HttpRouter, because it listens on a port of this computer",
                )));
            }
            let (p, port) = (ptr_arg(0), u64_arg(1));
            Ok(Value::U64(unsafe {
                if callee == "axiom_http_router_serve_async" {
                    jit_rt::axiom_http_router_serve_async(p, port)
                } else {
                    jit_rt::axiom_http_router_serve(p, port)
                }
            }))
        }

        // ---- std_gguf ----
        "axiom_gguf_new" => checked(|| unsafe { jit_rt::axiom_gguf_new() })
            .map(|p| owned(p, jit_rt::axiom_gguf_drop)),
        "axiom_gguf_open" => {
            let path = cstr_arg(0);
            let open = |path| checked(|| unsafe { jit_rt::axiom_gguf_open(path) });
            let file = world.with_file(&path, open);
            file.map(|p| owned(p, jit_rt::axiom_gguf_drop))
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
            let (file, name, tensor) = (ptr_arg(0), nm.as_ptr(), tensor_arg(2));
            let add = || checked(|| unsafe { jit_rt::axiom_gguf_add_tensor(file, name, tensor) });
            let added = world.spend_like(tensor).and_then(|()| add());
            added.map(|_| Value::Unit)
        }
        "axiom_gguf_add_q4_tensor" => {
            let nm = cstr_arg(1);
            let (file, name, tensor) = (ptr_arg(0), nm.as_ptr(), tensor_arg(2));
            let add =
                || checked(|| unsafe { jit_rt::axiom_gguf_add_q4_tensor(file, name, tensor) });
            let added = world.spend_like(tensor).and_then(|()| add());
            added.map(|_| Value::Unit)
        }
        "axiom_gguf_set_meta_u64" => {
            let k = cstr_arg(1);
            let (file, key, n) = (ptr_arg(0), k.as_ptr(), u64_arg(2));
            checked(|| unsafe { jit_rt::axiom_gguf_set_meta_u64(file, key, n) })
                .map(|_| Value::Unit)
        }
        "axiom_gguf_get_meta_u64" => {
            let k = cstr_arg(1);
            Ok(Value::U64(unsafe {
                jit_rt::axiom_gguf_get_meta_u64(ptr_arg(0), k.as_ptr())
            }))
        }
        "axiom_gguf_save" => {
            let path = cstr_arg(1);
            let file = ptr_arg(0);
            let save = |path| checked(|| unsafe { jit_rt::axiom_gguf_save(file, path) });
            world.with_file(&path, save).map(Value::U64)
        }
        "axiom_gguf_count" => Ok(Value::U64(unsafe { jit_rt::axiom_gguf_count(ptr_arg(0)) })),
        "axiom_gguf_get_tensor" => {
            let nm = cstr_arg(1);
            let (file, name) = (ptr_arg(0), nm.as_ptr());
            let tensor = world.new_tensor(|| unsafe { jit_rt::axiom_gguf_get_tensor(file, name) });
            // Only the copy tells its size.
            tensor.and_then(|copy| match &copy {
                Value::TensorPtr(raw) => match world.spend_like(*raw as *mut c_void) {
                    Ok(()) => Ok(copy),
                    Err(out_of_steps) => {
                        world.release(&copy);
                        Err(out_of_steps)
                    }
                },
                _ => Ok(copy),
            })
        }

        // ---- std_kv ----
        "axiom_kv_new" => {
            let (rows, cols) = (u64_arg(0), u64_arg(1));
            // It has a table of keys and one of values.
            let paid = world.spend_table(rows, cols);
            let paid = paid.and_then(|()| world.spend_table(rows, cols));
            let cache = paid.and_then(|()| checked(|| unsafe { jit_rt::axiom_kv_new(rows, cols) }));
            cache.map(|p| owned(p, jit_rt::axiom_kv_drop))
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
            let (cache, k, v) = (ptr_arg(0), tensor_arg(1), tensor_arg(2));
            let paid = world.spend_like(k).and_then(|()| world.spend_like(v));
            let append = || checked(|| unsafe { jit_rt::axiom_kv_append(cache, k, v) });
            paid.and_then(|()| append()).map(|_| Value::Unit)
        }
        "axiom_kv_len" => Ok(Value::U64(unsafe { jit_rt::axiom_kv_len(ptr_arg(0)) })),
        "axiom_kv_attend" => {
            let (cache, q) = (ptr_arg(0), tensor_arg(1));
            let paid = world.spend_like(q);
            paid.and_then(|()| world.new_tensor(|| unsafe { jit_rt::axiom_kv_attend(cache, q) }))
        }
        _ => return None,
    };
    Some(res)
}
