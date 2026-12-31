//! Direct zero-dependency WebAssembly 1.0 binary compiler (`.wasm`).
//! Compiles Axiom functions (standalone or `@client` sliced modules) to valid Wasm bytecode
//! executable directly in Node.js `WebAssembly.instantiate` and browsers.
//!
//! Host imports (module `"env"`):
//!   func 0: `clock_now() -> i64`
//!   func 1: `console_str(ptr: i32, len: i32) -> ()`, one line of UTF-8 text in `memory`; imported
//!           only by a module that prints
//!
//! Then one import for each endpoint of the server that a client can call (module `"rpc"`), with
//! the types of its parameters and its result.

use crate::ast::*;
use crate::backend::layout::NativeTypeLayout;
use crate::opt::ssa::{SsaFn, SsaLowering, SsaOp, SsaType, Terminator, ValueId};
use std::collections::{BTreeMap, BTreeSet};

mod collections;
mod component;
use super::embed_component::{Abi, Signature};
type Exports = BTreeMap<String, Signature>;
mod desugar;
mod linear_mem;
mod print;
mod validate;
use collections::{memory, RtHelper, WasmRtHelpers};
use linear_mem::{
    collect_reachable_internal_helpers, emit_wasm_body_from_full_ssa, wasm_param_val_ty,
};

const VAL_I32: u8 = 0x7F;
const VAL_I64: u8 = 0x7E;
const VAL_F64: u8 = 0x7C;
/// Traps if the `i32` on the stack is zero: `i32.eqz`, `if`, `unreachable`, `end`.
const TRAP_UNLESS: [u8; 5] = [0x45, 0x04, 0x40, 0x00, 0x0B];
const WASM_DATA_BASE: u32 = 1024;
const WASM_PAGE: u32 = 65536;
const WASM_MEMORY_EXPORT: &str = "memory";
const IMPORT_CLOCK_NOW: u32 = 0;
const IMPORT_CONSOLE_STR: u32 = 1;

/// Module-level WebAssembly linear memory pool: deduplicated static UTF-8 strings
/// (`[u32 len][utf8 bytes][0]` starting at byte offset 1024), before the heap.
#[derive(Default)]
struct WasmMemPool {
    str_addrs: BTreeMap<String, u32>,
    data_bytes: Vec<u8>,
    uses_heap: bool,
}

impl WasmMemPool {
    fn intern_str(&mut self, s: &str) -> u32 {
        if let Some(&addr) = self.str_addrs.get(s) {
            return addr;
        }
        while !self.data_bytes.len().is_multiple_of(4) {
            self.data_bytes.push(0);
        }
        let addr = WASM_DATA_BASE + self.data_bytes.len() as u32;
        self.data_bytes
            .extend_from_slice(&(s.len() as u32).to_le_bytes());
        self.data_bytes.extend_from_slice(s.as_bytes());
        self.data_bytes.push(0);
        self.str_addrs.insert(s.to_string(), addr);
        addr
    }

    fn heap_base(&self) -> u32 {
        (WASM_DATA_BASE + self.data_bytes.len() as u32 + 7) & !7
    }
}

#[derive(Debug, Clone)]
pub struct WasmBuildResult {
    pub bytes: Vec<u8>,
    pub exported_fns: Vec<String>,
    pub ssa_compiled_fns: usize,
    pub simd_loops_vectorized: usize,
}

/// The endpoints of the server that a module calls, by name.
pub type RpcImports = BTreeMap<String, ExternFnDef>;

enum Target<'a> {
    Web,
    WebStrings,
    Wasi,
    Component(&'a Exports),
}

pub fn emit_wasm_module(m_in: &Module, rpc: &RpcImports) -> Result<WasmBuildResult, String> {
    emit_wasm_module_impl(m_in, rpc, Target::Web)
}

/// Compile an Axiom module to standalone WebAssembly 1.0 with full UTF-8 linear-memory
/// string ABI exports (`axiom_alloc`, `axiom_str_alloc`, `axiom_str_free`, `axiom_str_ptr`,
/// `axiom_str_byte_len`), exporting both scalar functions and functions with `str` parameters or return values.
pub fn emit_wasm_module_with_str_abi(
    m_in: &Module,
    rpc: &RpcImports,
) -> Result<WasmBuildResult, String> {
    emit_wasm_module_impl(m_in, rpc, Target::WebStrings)
}

/// Compile an Axiom module to a standalone WASI preview1 binary (`wasi_snapshot_preview1.fd_write`,
/// `memory`, and `_start` entrypoint) executable directly in `wasmtime`, `wasmer`, or Node.js `node:wasi`.
pub fn emit_wasi_module(m_in: &Module) -> Result<WasmBuildResult, String> {
    emit_wasm_module_impl(m_in, &BTreeMap::new(), Target::Wasi)
}

pub(super) fn component_core(m: &Module, exports: &Exports) -> Result<Vec<u8>, String> {
    let core = emit_wasm_module_impl(m, &BTreeMap::new(), Target::Component(exports))?;
    for name in exports.keys() {
        if !core.exported_fns.contains(name) {
            return Err(format!(
                "wasm: cannot export `{name}` from the component core"
            ));
        }
    }
    Ok(core.bytes)
}

/// Minimal zero-dependency JS helper for passing UTF-8 strings to/from a WASM module
/// compiled with `emit_wasm_module_with_str_abi`. A handle from `writeAxiomStr` or from an export
/// keeps its memory until `exports.axiom_str_free(handle)`.
pub fn wasm_js_string_bridge_snippet() -> &'static str {
    r#"const __axEnc = new TextEncoder();
const __axDec = new TextDecoder();
function writeAxiomStr(exports, str) {
  const bytes = __axEnc.encode(str);
  const handle = exports.axiom_str_alloc(bytes.length);
  const ptr = exports.axiom_str_ptr(handle);
  new Uint8Array(exports.memory.buffer, ptr, bytes.length).set(bytes);
  return handle;
}
function readAxiomStr(exports, handle) {
  const ptr = exports.axiom_str_ptr(handle);
  const len = exports.axiom_str_byte_len(handle);
  return __axDec.decode(new Uint8Array(exports.memory.buffer, ptr, len));
}"#
}

fn emit_wasm_module_impl(
    m_in: &Module,
    rpc: &RpcImports,
    target: Target<'_>,
) -> Result<WasmBuildResult, String> {
    let is_wasi = matches!(target, Target::Wasi);
    let export_str_abi = matches!(target, Target::WebStrings);
    let component = matches!(target, Target::Component(_));
    let mut m_spec = m_in.clone();
    desugar::desugar(&mut m_spec);
    m_spec
        .items
        .extend(rpc.values().cloned().map(Item::ExternFn));
    print::add_print_functions(&mut m_spec, is_wasi)?;
    let _ = crate::mono::specialize_module(&mut m_spec);
    print::keep_unit_main_silent(&mut m_spec);
    let m = &m_spec;
    let mut public = public_fns(m_in);
    if let Target::Component(exports) = target {
        public.retain(|name| exports.contains_key(*name));
    }
    let has_wasm_types = if export_str_abi || is_wasi {
        is_wasm_str_abi_fn
    } else {
        is_wasm_compilable_fn
    };
    let exported_candidates: Vec<&FnDef> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) => {
                let entry = f.name == print::PRINT_MAIN || (is_wasi && f.name == "main");
                (if component {
                    public.contains(f.name.as_str())
                } else {
                    (entry || public.contains(f.name.as_str())) && has_wasm_types(f)
                })
                .then_some(f)
            }
            _ => None,
        })
        .collect();

    if exported_candidates.is_empty() {
        return Err("no WebAssembly-compatible functions found in module".into());
    }
    if is_wasi
        && !exported_candidates
            .iter()
            .any(|f| f.name == "main" && f.params.is_empty())
    {
        return Err("WASI target requires a zero-argument `fn main()` entrypoint".into());
    }
    // WASI preview1 imports:
    //   0: fd_write(i32, i32, i32, i32) -> i32
    //   1: args_sizes_get(i32, i32) -> i32
    //   2: args_get(i32, i32) -> i32
    //   3: clock_time_get(i32, i64, i32) -> i32
    //   4: random_get(i32, i32) -> i32
    //   5: environ_sizes_get(i32, i32) -> i32
    //   6: environ_get(i32, i32) -> i32
    //   7: proc_exit(i32) -> ()
    //   8: path_open(i32, i32, i32, i32, i32, i64, i64, i32, i32) -> i32
    //   9: fd_read(i32, i32, i32, i32) -> i32
    //  10: fd_close(i32) -> i32
    // Reachable non-scalar helpers (e.g. `str`/`Vec`/struct/enum/`mut` internal helpers) are
    // compiled as internal (non-exported) WASM functions when Full-SSA accepts them.
    let lowering = SsaLowering::for_one_thread(m);
    let type_layout = NativeTypeLayout::from_module(m);
    let (candidate_helpers, lowered) = collect_reachable_internal_helpers(
        m,
        &exported_candidates,
        &lowering,
        type_layout.as_ref(),
    );
    let prints = lowered.values().flatten().any(print::prints);
    let rpc_base = match target {
        Target::Component(_) => 0,
        Target::Wasi => 11,
        _ if prints => IMPORT_CONSOLE_STR + 1,
        _ => IMPORT_CONSOLE_STR,
    };
    let import_count = rpc_base + rpc.len() as u32;
    let export_count = exported_candidates.len();

    // Try compiling with internal helpers first; if any helper uses host-only ops unsupported
    // in WASM, cleanly retry with exported scalar functions only (never leaving dangling calls).
    let mut refused_helper = None;
    let (
        types,
        fn_type_indices,
        rpc_type_indices,
        code_bodies,
        mem_pool,
        ssa_compiled_fns,
        simd_loops_vectorized,
        backend_exports,
        user_fns,
    ) = 'compile: {
        for include_helpers in [true, false] {
            if include_helpers && candidate_helpers.is_empty() {
                continue;
            }
            let mut fns: Vec<&FnDef> = exported_candidates.clone();
            if include_helpers {
                fns.extend(candidate_helpers.iter().copied());
            }

            // Build deduplicated Type section:
            // Env mode:
            //   Type 0: () -> (i64)                    [env.clock_now]
            //   Type 1: (i32, i32) -> ()               [env.console_str]
            // WASI mode:
            //   Type 0: (i32, i32, i32, i32) -> (i32)  [fd_write, fd_read]
            //   Type 1: (i32, i32) -> (i32)            [args_sizes_get, args_get, random_get, environ_*]
            //   Type 2: (i32, i64, i32) -> (i32)       [clock_time_get]
            //   Type 3: (i32) -> ()                    [proc_exit]
            //   Type 4: (i32,i32,i32,i32,i32,i64,i64,i32,i32) -> (i32) [path_open]
            //   Type 5: (i32) -> (i32)                 [fd_close]
            let mut types: Vec<(Vec<u8>, Vec<u8>)> = if is_wasi {
                vec![
                    (vec![VAL_I32, VAL_I32, VAL_I32, VAL_I32], vec![VAL_I32]),
                    (vec![VAL_I32, VAL_I32], vec![VAL_I32]),
                    (vec![VAL_I32, VAL_I64, VAL_I32], vec![VAL_I32]),
                    (vec![VAL_I32], vec![]),
                    (
                        vec![
                            VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I64, VAL_I64, VAL_I32,
                            VAL_I32,
                        ],
                        vec![VAL_I32],
                    ),
                    (vec![VAL_I32], vec![VAL_I32]),
                ]
            } else {
                vec![(vec![], vec![VAL_I64]), (vec![VAL_I32, VAL_I32], vec![])]
            };

            let mut fn_indices: BTreeMap<String, u32> = BTreeMap::new();
            let mut fn_type_indices: Vec<u32> = Vec::new();
            let mut fn_defs_map: BTreeMap<String, &FnDef> = BTreeMap::new();

            for (i, f) in fns.iter().enumerate() {
                let idx = import_count + i as u32;
                fn_indices.insert(f.name.clone(), idx);
                fn_defs_map.insert(f.name.clone(), *f);

                let params: Vec<u8> = f.params.iter().map(wasm_param_val_ty).collect();
                let results = vec![wasm_val_ty(&f.ret_ty)];
                fn_type_indices.push(type_index(&mut types, (params, results)));
            }
            let mut rpc_type_indices = Vec::new();
            let mut rpc_signatures = BTreeMap::new();
            for (idx, (name, f)) in (rpc_base..).zip(rpc) {
                fn_indices.insert(name.clone(), idx);
                let params = f.params.iter().map(wasm_param_val_ty).collect();
                let sig = (params, vec![wasm_val_ty(&f.ret_ty)]);
                rpc_type_indices.push(type_index(&mut types, sig.clone()));
                rpc_signatures.insert(idx, sig);
            }

            let mut mem_pool = WasmMemPool::default();
            let mut rt_helpers =
                WasmRtHelpers::new(import_count + fns.len() as u32, rpc_signatures);
            let mut code_bodies: Vec<Vec<u8>> = Vec::new();
            let mut simd_loops_vectorized = 0usize;
            let mut helpers_ok = true;
            let mut uses_memory: BTreeSet<&str> = BTreeSet::new();

            for (idx, f) in fns.iter().enumerate() {
                let is_export = idx < export_count;
                let scalar = (is_export && (!component || is_wasm_compilable_fn(f)))
                    .then(|| lowering.promoted_optimized(f))
                    .flatten()
                    .filter(|ssa| !(is_wasi && uses_host_value(ssa)))
                    .and_then(|mut ssa| {
                        ssa.if_convert_diamonds();
                        ssa.merge_linear_blocks();
                        emit_wasm_body_from_ssa(f, &ssa, &fn_indices, &fn_defs_map, &mut rt_helpers)
                    });
                if scalar.is_none() {
                    uses_memory.insert(&f.name);
                }
                let body = match (scalar, &type_layout, &lowered[&f.name]) {
                    (Some(body), ..) => Ok(body),
                    (_, Err(reason), _) | (_, _, Err(reason)) => Err(reason.clone()),
                    (_, Ok(layout), Ok(ssa)) => emit_wasm_body_from_full_ssa(
                        f,
                        ssa,
                        layout,
                        &fn_indices,
                        &fn_defs_map,
                        &mut mem_pool,
                        &mut rt_helpers,
                        is_wasi,
                        &mut simd_loops_vectorized,
                    )
                    .unwrap_or_else(|| Err("a value in it has no form on Wasm".into())),
                };
                match body {
                    Ok(body) => code_bodies.push(body),
                    Err(reason) => {
                        let refused = format!("wasm: cannot compile `{}`: {reason}", f.name);
                        if is_export {
                            return Err(refused_helper.unwrap_or(refused));
                        }
                        refused_helper = Some(refused);
                        helpers_ok = false;
                        break;
                    }
                }
            }

            if helpers_ok {
                if component && rt_helpers.uses_env() {
                    return Err(
                        "component exports cannot call host clock or console functions".into(),
                    );
                }
                let mut abi_exports: Vec<(&'static str, u32)> = Vec::new();
                let ssa_compiled_fns = code_bodies.len();
                if export_str_abi {
                    abi_exports.push((
                        "axiom_alloc",
                        rt_helpers.require(RtHelper::HostAlloc, &mut mem_pool),
                    ));
                    abi_exports.push((
                        "axiom_str_alloc",
                        rt_helpers.require(RtHelper::HostStrAlloc, &mut mem_pool),
                    ));
                    abi_exports.push((
                        "axiom_str_ptr",
                        rt_helpers.require(RtHelper::StrPtr, &mut mem_pool),
                    ));
                    abi_exports.push((
                        "axiom_str_byte_len",
                        rt_helpers.require(RtHelper::StrByteLen, &mut mem_pool),
                    ));
                }
                let dynamic = match target {
                    Target::Component(exports)
                        if exports.values().any(|s| s.params.iter().any(Abi::dynamic)) =>
                    {
                        Some(
                            [RtHelper::HostAlloc, RtHelper::Free, RtHelper::VecNew]
                                .map(|h| rt_helpers.require(h, &mut mem_pool)),
                        )
                    }
                    _ => None,
                };
                // WASI calls the program only once, and its imports do not call it.
                let boundary = (mem_pool.uses_heap && !is_wasi).then(|| {
                    [
                        RtHelper::FromHost,
                        RtHelper::ScopeEnter,
                        RtHelper::ScopeExit,
                    ]
                    .map(|helper| rt_helpers.require(helper, &mut mem_pool))
                });
                let host_texts = boundary.filter(|_| export_str_abi).map(|[from_host, ..]| {
                    let [copy, free] = [RtHelper::StrCopy, RtHelper::Free]
                        .map(|helper| rt_helpers.require(helper, &mut mem_pool));
                    let heap = mem_pool.heap_base();
                    let free_body = memory::emit_host_str_free(heap, from_host, free);
                    ((copy, heap), free_body)
                });
                rt_helpers.emit_into(&mut types, &mut fn_type_indices, &mut code_bodies);
                let str_copy = host_texts.map(|(copy, free_body)| {
                    let free_idx = import_count + code_bodies.len() as u32;
                    fn_type_indices.push(type_index(&mut types, (vec![VAL_I64], Vec::new())));
                    code_bodies.push(free_body);
                    abi_exports.push(("axiom_str_free", free_idx));
                    copy
                });
                if is_wasi {
                    let entry = fn_indices
                        .get(print::PRINT_MAIN)
                        .unwrap_or(&fn_indices["main"]);
                    let start_idx = import_count + code_bodies.len() as u32;
                    fn_type_indices.push(type_index(&mut types, (Vec::new(), Vec::new())));

                    code_bodies.push(drop_result(0, *entry));
                    abi_exports.push(("_start", start_idx));
                }
                let mut user_fns: Vec<u32> =
                    (import_count..).take(exported_candidates.len()).collect();
                if let Some(boundary) = boundary.filter(|_| !component) {
                    add_callers(&mut uses_memory, &lowered);
                    for (at, f) in exported_candidates.iter().enumerate() {
                        if !uses_memory.contains(f.name.as_str()) {
                            continue;
                        }
                        let copy = str_copy.filter(|_| !is_wasm_scalar_ty(&f.ret_ty));
                        let params = f.params.len() as u32;
                        let body = memory::emit_export(params, user_fns[at], copy, boundary);
                        user_fns[at] = import_count + code_bodies.len() as u32;
                        fn_type_indices.push(fn_type_indices[at]);
                        code_bodies.push(body);
                    }
                }
                if let Target::Component(exports) = target {
                    if let Some([alloc, free, ..]) = dynamic {
                        abi_exports.push(("component:realloc", code_bodies.len() as u32));
                        fn_type_indices
                            .push(type_index(&mut types, (vec![VAL_I32; 4], vec![VAL_I32])));
                        code_bodies.push(component::realloc(alloc, free));
                    }
                    for (f, idx) in exported_candidates.iter().zip(&mut user_fns) {
                        let sig = &exports[&f.name];
                        let (ty, body) =
                            component::adapter(sig, *idx, &mut mem_pool, boundary, dynamic)?;
                        *idx = code_bodies.len() as u32;
                        fn_type_indices.push(type_index(&mut types, ty));
                        code_bodies.push(body);
                    }
                }
                break 'compile (
                    types,
                    fn_type_indices,
                    rpc_type_indices,
                    code_bodies,
                    mem_pool,
                    ssa_compiled_fns,
                    simd_loops_vectorized,
                    abi_exports,
                    user_fns,
                );
            }
        }
        unreachable!("export-only compilation pass always completes or returns Err")
    };

    // Assemble complete Wasm 1.0 binary
    let mut wasm = Vec::new();
    // Magic + Version 1
    wasm.extend_from_slice(&[0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00]);

    // Section 1: Type
    let mut sec1 = Vec::new();
    write_u32_leb(&mut sec1, types.len() as u32);
    for (params, results) in &types {
        sec1.push(0x60); // functype
        write_u32_leb(&mut sec1, params.len() as u32);
        sec1.extend_from_slice(params);
        write_u32_leb(&mut sec1, results.len() as u32);
        sec1.extend_from_slice(results);
    }
    write_section(&mut wasm, 1, &sec1);

    // Section 2: Import (11 WASI preview1 syscalls in WASI mode, or the host fns in "env")
    let mut sec2 = Vec::new();
    write_u32_leb(&mut sec2, import_count);
    if is_wasi {
        write_import_func(&mut sec2, "wasi_snapshot_preview1", "fd_write", 0);
        write_import_func(&mut sec2, "wasi_snapshot_preview1", "args_sizes_get", 1);
        write_import_func(&mut sec2, "wasi_snapshot_preview1", "args_get", 1);
        write_import_func(&mut sec2, "wasi_snapshot_preview1", "clock_time_get", 2);
        write_import_func(&mut sec2, "wasi_snapshot_preview1", "random_get", 1);
        write_import_func(&mut sec2, "wasi_snapshot_preview1", "environ_sizes_get", 1);
        write_import_func(&mut sec2, "wasi_snapshot_preview1", "environ_get", 1);
        write_import_func(&mut sec2, "wasi_snapshot_preview1", "proc_exit", 3);
        write_import_func(&mut sec2, "wasi_snapshot_preview1", "path_open", 4);
        write_import_func(&mut sec2, "wasi_snapshot_preview1", "fd_read", 0);
        write_import_func(&mut sec2, "wasi_snapshot_preview1", "fd_close", 5);
    } else if !component {
        write_import_func(&mut sec2, "env", "clock_now", 0);
        if prints {
            write_import_func(&mut sec2, "env", "console_str", 1);
        }
    }
    for (name, tidx) in rpc.keys().zip(rpc_type_indices) {
        write_import_func(&mut sec2, "rpc", name, tidx);
    }
    if import_count != 0 {
        write_section(&mut wasm, 2, &sec2);
    }

    // Section 3: Function
    let mut sec3 = Vec::new();
    write_u32_leb(&mut sec3, fn_type_indices.len() as u32);
    for tidx in &fn_type_indices {
        write_u32_leb(&mut sec3, *tidx);
    }
    write_section(&mut wasm, 3, &sec3);

    // Section 5: Memory (large enough for the static data)
    let mut sec5 = Vec::new();
    write_u32_leb(&mut sec5, 1);
    sec5.push(0x00); // min only
    write_u32_leb(&mut sec5, mem_pool.heap_base().div_ceil(WASM_PAGE));
    write_section(&mut wasm, 5, &sec5);

    // Section 6: Global (the state of the heap and the stack, emitted only when needed)
    if mem_pool.uses_heap {
        let globals = memory::globals(mem_pool.heap_base());
        let mut sec6 = Vec::new();
        write_u32_leb(&mut sec6, globals.len() as u32);
        for first_value in globals {
            sec6.push(VAL_I32);
            sec6.push(0x01); // mutable
            sec6.push(0x41); // i32.const
            write_i64_sleb(&mut sec6, first_value.into());
            sec6.push(0x0B); // end init expr
        }
        write_section(&mut wasm, 6, &sec6);
    }

    // Section 7: Export ("memory" + exported user functions + optional linear-memory ABI helpers)
    // Wasm has one name space for all exports. The host needs the names of the backend, so a user
    // function with the same name stays callable only from inside the module.
    let backend_owns = |name: &str| {
        (!component && name == WASM_MEMORY_EXPORT)
            || backend_exports.iter().any(|(owned, _)| *owned == name)
    };
    let user_exports: Vec<(&str, u32)> = exported_candidates
        .iter()
        .zip(user_fns)
        .map(|(f, idx)| (f.name.as_str(), idx))
        .filter(|(name, _)| public.contains(name) && !backend_owns(name))
        .collect();
    let mut sec7 = Vec::new();
    write_u32_leb(
        &mut sec7,
        (1 + user_exports.len() + backend_exports.len()) as u32,
    );
    write_export(
        &mut sec7,
        if component {
            "component:memory"
        } else {
            WASM_MEMORY_EXPORT
        },
        0x02,
        0,
    );
    for (name, fidx) in user_exports.iter().chain(&backend_exports) {
        write_export(&mut sec7, name, 0x00, *fidx);
    }
    write_section(&mut wasm, 7, &sec7);

    // Section 10: Code
    let mut sec10 = Vec::new();
    write_u32_leb(&mut sec10, code_bodies.len() as u32);
    for body in &code_bodies {
        write_u32_leb(&mut sec10, body.len() as u32);
        sec10.extend_from_slice(body);
    }
    write_section(&mut wasm, 10, &sec10);

    // Section 11: Data (static UTF-8 string pool at offset 1024, emitted only when non-empty)
    if !mem_pool.data_bytes.is_empty() {
        let mut sec11 = Vec::new();
        write_u32_leb(&mut sec11, 1); // 1 active segment
        write_u32_leb(&mut sec11, 0); // memory 0
        sec11.push(0x41); // i32.const WASM_DATA_BASE
        write_i64_sleb(&mut sec11, WASM_DATA_BASE as i64);
        sec11.push(0x0B); // end offset expr
        write_u32_leb(&mut sec11, mem_pool.data_bytes.len() as u32);
        sec11.extend_from_slice(&mem_pool.data_bytes);
        write_section(&mut wasm, 11, &sec11);
    }

    validate::validate_module(&wasm)
        .map_err(|e| format!("wasm: the compiler produced an invalid module: {e}"))?;

    let start = is_wasi.then_some("_start");
    Ok(WasmBuildResult {
        bytes: wasm,
        exported_fns: start
            .into_iter()
            .chain(user_exports.iter().map(|(name, _)| *name))
            .map(String::from)
            .collect(),
        ssa_compiled_fns,
        simd_loops_vectorized,
    })
}

/// Axiom returns an i64 for unit. WASI and canonical ABI callers expect no result.
fn drop_result(params: u32, entry: u32) -> Vec<u8> {
    let mut body = vec![0]; // no locals
    for i in 0..params {
        body.push(0x20); // local.get
        write_u32_leb(&mut body, i);
    }
    body.push(0x10); // call
    write_u32_leb(&mut body, entry);
    body.extend([0x1a, 0x0b]); // drop, end
    body
}

type WasmSignature = (Vec<u8>, Vec<u8>);

/// The place of `sig` in the type section, which has each signature once.
fn type_index(types: &mut Vec<WasmSignature>, sig: WasmSignature) -> u32 {
    let known = types.iter().position(|t| *t == sig);
    known.unwrap_or_else(|| {
        types.push(sig);
        types.len() - 1
    }) as u32
}

/// Adds every function that calls one of `fns`, directly or not.
fn add_callers<'a>(
    fns: &mut BTreeSet<&'a str>,
    lowered: &'a BTreeMap<String, Result<SsaFn, String>>,
) {
    loop {
        let calls_one = |ssa: &SsaFn| {
            let mut ops = ssa.blocks.iter().flat_map(|bb| &bb.insts).map(|i| &i.op);
            ops.any(|op| matches!(op, SsaOp::Call { callee, .. } if fns.contains(callee.as_str())))
        };
        let callers: Vec<&str> = lowered
            .iter()
            .filter(|(name, ssa)| !fns.contains(name.as_str()) && ssa.iter().any(calls_one))
            .map(|(name, _)| name.as_str())
            .collect();
        if callers.is_empty() {
            return;
        }
        fns.extend(callers);
    }
}

fn uses_host_value(ssa: &SsaFn) -> bool {
    let mut ops = ssa.blocks.iter().flat_map(|bb| &bb.insts).map(|i| &i.op);
    ops.any(|op| matches!(op, SsaOp::GlobalClockNow | SsaOp::GlobalRandNext))
}

fn ssa_wasm_val_ty(ty: &SsaType) -> Option<u8> {
    match ty {
        SsaType::U64 | SsaType::I64 | SsaType::Unit => Some(VAL_I64),
        SsaType::F64 => Some(VAL_F64),
        SsaType::Bool => Some(VAL_I32),
        _ => None,
    }
}

/// Compile an optimized Middle-End `SsaFn` (SCCP + GVN + LICM + DCE) directly to a valid
/// WebAssembly 1.0 function body (stack-direct for single-block functions; structured CFG
/// dispatch loop with stack-based parallel phi copies for arbitrary multi-block CFGs).
fn emit_wasm_body_from_ssa(
    f: &FnDef,
    ssa: &SsaFn,
    fn_indices: &BTreeMap<String, u32>,
    fn_defs: &BTreeMap<String, &FnDef>,
    helpers: &mut WasmRtHelpers,
) -> Option<Vec<u8>> {
    let mut arithmetic = WasmArithmetic { helpers };
    if ssa.params.len() != f.params.len() {
        return None;
    }

    let rpo = ssa.compute_rpo();
    if rpo.is_empty() {
        return None;
    }

    // Validate all reachable ops & collect ValueId -> SsaType
    let mut val_tys: BTreeMap<ValueId, SsaType> = BTreeMap::new();
    let mut param_map: BTreeMap<ValueId, u32> = BTreeMap::new();
    for (idx, (_, pty, pid)) in ssa.params.iter().enumerate() {
        ssa_wasm_val_ty(pty)?;
        val_tys.insert(*pid, pty.clone());
        param_map.insert(*pid, idx as u32);
    }
    for &bid in &rpo {
        let bb = &ssa.blocks[bid];
        for phi in &bb.phis {
            ssa_wasm_val_ty(&phi.ty)?;
            val_tys.insert(phi.id, phi.ty.clone());
        }
        for inst in &bb.insts {
            ssa_wasm_val_ty(&inst.ty)?;
            val_tys.insert(inst.id, inst.ty.clone());
            match &inst.op {
                SsaOp::Param(..)
                | SsaOp::ConstInt(_)
                | SsaOp::ConstFloat(_)
                | SsaOp::ConstBool(_)
                | SsaOp::ConstUnit
                | SsaOp::Copy(_)
                | SsaOp::Coerce { .. }
                | SsaOp::Select { .. }
                | SsaOp::Assert { .. }
                | SsaOp::GlobalClockNow
                | SsaOp::UnaryOp { .. } => {}
                SsaOp::BinOp { op, .. } => {
                    if matches!(op, BinOp::And | BinOp::Or) {
                        return None;
                    }
                }
                SsaOp::Call { callee, .. } => {
                    // This form passes a struct field by field, but a helper takes its address.
                    if !fn_defs
                        .get(callee)
                        .is_some_and(|f| is_wasm_compilable_fn(f))
                    {
                        return None;
                    }
                }
                _ => return None,
            }
        }
    }

    let ret_wty = wasm_val_ty(&f.ret_ty);

    // Fast path for single-reachable-block SSA functions: emit directly onto the WASM value stack
    // when the block has no phis and cleanly evaluates the return expression!
    if rpo.len() == 1 && ssa.blocks[rpo[0]].phis.is_empty() {
        if let Terminator::Return(ret_opt) = ssa.blocks[rpo[0]].term {
            let bb = &ssa.blocks[rpo[0]];
            let mut use_counts: BTreeMap<ValueId, usize> = BTreeMap::new();
            for inst in &bb.insts {
                for opnd in inst.op.operands() {
                    *use_counts.entry(opnd).or_insert(0) += 1;
                }
            }
            if let Some(rv) = ret_opt {
                *use_counts.entry(rv).or_insert(0) += 1;
            }
            let pure_inlineable = bb.insts.iter().all(|inst| {
                let has_effect = matches!(
                    inst.op,
                    SsaOp::Call { .. } | SsaOp::Assert { .. } | SsaOp::GlobalClockNow
                );
                !has_effect
                    // Unused expressions may still fault. Keep the original evaluation
                    // order when there are instructions outside the return tree.
                    && (matches!(inst.op, SsaOp::Param(..))
                        || use_counts.get(&inst.id).copied() == Some(1))
            });
            if pure_inlineable {
                let def_map: BTreeMap<ValueId, &crate::opt::ssa::SsaInst> =
                    bb.insts.iter().map(|i| (i.id, i)).collect();
                let mut expr_bytes = Vec::new();
                if let Some(rv) = ret_opt {
                    emit_wasm_ssa_tree_val(
                        rv,
                        &def_map,
                        &param_map,
                        &val_tys,
                        &mut arithmetic,
                        &mut expr_bytes,
                    )?;
                } else {
                    emit_wasm_zero(ret_wty, &mut expr_bytes);
                }
                expr_bytes.push(0x0B); // end
                let mut body = Vec::new();
                write_u32_leb(&mut body, 0); // 0 extra locals
                body.extend_from_slice(&expr_bytes);
                return Some(body);
            }
        }
    }

    // General multi-block (or multi-use) SSA CFG emitter:
    // Every non-param ValueId gets a typed WASM local; multi-block CFGs execute in a
    // single structured dispatch loop with stack-based parallel phi copies.
    let mut val_locals: BTreeMap<ValueId, u32> = param_map.clone();
    let mut extra_local_types: Vec<u8> = Vec::new();
    let mut next_local = f.params.len() as u32;

    let pc_local = if rpo.len() > 1 {
        let idx = next_local;
        next_local += 1;
        extra_local_types.push(VAL_I32);
        Some(idx)
    } else {
        None
    };

    for &bid in &rpo {
        let bb = &ssa.blocks[bid];
        for phi in &bb.phis {
            if let std::collections::btree_map::Entry::Vacant(e) = val_locals.entry(phi.id) {
                let wty = ssa_wasm_val_ty(&phi.ty)?;
                e.insert(next_local);
                next_local += 1;
                extra_local_types.push(wty);
            }
        }
        for inst in &bb.insts {
            if let SsaOp::Param(pi, _) = inst.op {
                val_locals.insert(inst.id, pi as u32);
                continue;
            }
            if let std::collections::btree_map::Entry::Vacant(e) = val_locals.entry(inst.id) {
                let wty = ssa_wasm_val_ty(&inst.ty)?;
                e.insert(next_local);
                next_local += 1;
                extra_local_types.push(wty);
            }
        }
    }

    let mut code = Vec::new();
    if let Some(pc) = pc_local {
        code.push(0x41); // i32.const entry
        write_i64_sleb(&mut code, ssa.entry as i64);
        code.push(0x21); // local.set $pc
        write_u32_leb(&mut code, pc);
        code.push(0x03); // loop (void)
        code.push(0x40);
    }

    for &bid in &rpo {
        let bb = &ssa.blocks[bid];
        if let Some(pc) = pc_local {
            code.push(0x20); // local.get $pc
            write_u32_leb(&mut code, pc);
            code.push(0x41); // i32.const bb.id
            write_i64_sleb(&mut code, bb.id as i64);
            code.push(0x46); // i32.eq
            code.push(0x04); // if (void)
            code.push(0x40);
        }

        for inst in &bb.insts {
            if matches!(inst.op, SsaOp::Param(..)) {
                continue;
            }
            emit_wasm_ssa_inst(
                inst,
                &val_locals,
                &val_tys,
                fn_indices,
                fn_defs,
                &mut arithmetic,
                &mut code,
            )?;
            let dst = val_locals[&inst.id];
            code.push(0x21); // local.set dst
            write_u32_leb(&mut code, dst);
        }

        match bb.term {
            Terminator::Jump(tgt) => {
                emit_wasm_phi_copies(bb.id, tgt, ssa, &val_locals, &|_| None, &mut code);
                if let Some(pc) = pc_local {
                    code.push(0x41);
                    write_i64_sleb(&mut code, tgt as i64);
                    code.push(0x21);
                    write_u32_leb(&mut code, pc);
                    code.push(0x0C); // br 1 (back to loop header)
                    write_u32_leb(&mut code, 1);
                }
            }
            Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } => {
                let pc = pc_local?;
                let cloc = *val_locals.get(&cond)?;
                code.push(0x20); // local.get cond
                write_u32_leb(&mut code, cloc);
                if val_tys.get(&cond) != Some(&SsaType::Bool) {
                    code.push(0x42);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x52); // i64.ne
                }
                code.push(0x04); // if (void)
                code.push(0x40);
                emit_wasm_phi_copies(bb.id, then_bb, ssa, &val_locals, &|_| None, &mut code);
                code.push(0x41);
                write_i64_sleb(&mut code, then_bb as i64);
                code.push(0x21);
                write_u32_leb(&mut code, pc);
                code.push(0x0C); // br 2 (back to loop header)
                write_u32_leb(&mut code, 2);
                code.push(0x05); // else
                emit_wasm_phi_copies(bb.id, else_bb, ssa, &val_locals, &|_| None, &mut code);
                code.push(0x41);
                write_i64_sleb(&mut code, else_bb as i64);
                code.push(0x21);
                write_u32_leb(&mut code, pc);
                code.push(0x0C); // br 2 (back to loop header)
                write_u32_leb(&mut code, 2);
                code.push(0x0B); // end if
            }
            Terminator::Return(val) => {
                if let Some(rv) = val {
                    let rloc = *val_locals.get(&rv)?;
                    code.push(0x20);
                    write_u32_leb(&mut code, rloc);
                    let ret = SsaType::from_type_expr(&f.ret_ty);
                    emit_wasm_coerce(val_tys.get(&rv)?, &ret, &mut code)?;
                } else {
                    emit_wasm_zero(ret_wty, &mut code);
                }
                if pc_local.is_some() {
                    code.push(0x0F); // return
                }
            }
            Terminator::Unreachable => {
                code.push(0x00); // unreachable
            }
        }

        if pc_local.is_some() {
            code.push(0x0B); // end if (pc == bb.id)
        }
    }

    if pc_local.is_some() {
        code.push(0x0B); // end loop
        code.push(0x00); // unreachable
    }
    code.push(0x0B); // end function

    let mut body = Vec::new();
    write_u32_leb(&mut body, extra_local_types.len() as u32);
    for lty in &extra_local_types {
        write_u32_leb(&mut body, 1);
        body.push(*lty);
    }
    body.extend_from_slice(&code);
    Some(body)
}

fn emit_wasm_zero(wty: u8, out: &mut Vec<u8>) {
    match wty {
        VAL_I32 => {
            out.push(0x41);
            write_i64_sleb(out, 0);
        }
        VAL_F64 => {
            out.push(0x44);
            out.extend_from_slice(&0.0f64.to_le_bytes());
        }
        _ => {
            out.push(0x42);
            write_i64_sleb(out, 0);
        }
    }
}

fn emit_wasm_coerce(from: &SsaType, to: &SsaType, out: &mut Vec<u8>) -> Option<()> {
    use linear_mem::full_ssa_wasm_val_ty as word_ty;
    match (word_ty(from)?, word_ty(to)?) {
        (from_w, to_w) if from_w == to_w => {}
        (VAL_I32, VAL_I64) => out.push(0xAD), // i64.extend_i32_u
        (VAL_I64, VAL_I32) => {
            out.push(0x42);
            write_i64_sleb(out, 0);
            out.push(0x52); // i64.ne
        }
        (VAL_I64, VAL_F64) if *from == SsaType::I64 => out.push(0xB9), // f64.convert_i64_s
        (VAL_I64, VAL_F64) => out.push(0xBA),                          // f64.convert_i64_u
        (VAL_F64, VAL_I64) if *to == SsaType::I64 => out.push(0xB0),   // i64.trunc_f64_s
        (VAL_F64, VAL_I64) => out.push(0xB1),                          // i64.trunc_f64_u
        _ => return None,
    }
    Some(())
}

/// `words` gives the size of an aggregate. The local of a phi with one is the address of the memory
/// that belongs to the phi.
fn emit_wasm_phi_copies(
    from_bb: usize,
    to_bb: usize,
    ssa: &SsaFn,
    val_locals: &BTreeMap<ValueId, u32>,
    words: &dyn Fn(ValueId) -> Option<usize>,
    out: &mut Vec<u8>,
) {
    let mut pairs: Vec<(u32, u32, Option<usize>)> = Vec::new();
    for phi in &ssa.blocks[to_bb].phis {
        if let Some(&(_, src_v)) = phi.incoming.iter().find(|&&(p, _)| p == from_bb) {
            if let (Some(&dst_l), Some(&src_l)) = (val_locals.get(&phi.id), val_locals.get(&src_v))
            {
                if dst_l != src_l {
                    pairs.push((dst_l, src_l, words(phi.id)));
                }
            }
        }
    }
    let address = |local: u32, out: &mut Vec<u8>| {
        out.push(0x20); // local.get
        write_u32_leb(out, local);
        out.push(0xA7); // i32.wrap_i64
    };
    // Push all incoming values first, then pop in reverse for true parallel-copy semantics!
    for &(dst_l, src_l, words) in &pairs {
        let Some(words) = words else {
            out.push(0x20); // local.get
            write_u32_leb(out, src_l);
            continue;
        };
        for k in 0..words as u32 {
            address(dst_l, out);
            address(src_l, out);
            out.extend([0x29, 0x03]); // i64.load
            write_u32_leb(out, k * 8);
        }
    }
    for &(dst_l, _, words) in pairs.iter().rev() {
        let Some(words) = words else {
            out.push(0x21); // local.set
            write_u32_leb(out, dst_l);
            continue;
        };
        for k in (0..words as u32).rev() {
            out.extend([0x37, 0x03]); // i64.store
            write_u32_leb(out, k * 8);
        }
    }
}

struct WasmArithmetic<'a> {
    helpers: &'a mut WasmRtHelpers,
}

fn emit_wasm_binop(
    op: BinOp,
    lhs_ty: &SsaType,
    rhs_ty: &SsaType,
    native_safe: bool,
    helpers: &mut WasmRtHelpers,
    out: &mut Vec<u8>,
) -> Option<()> {
    let is_f64 = *lhs_ty == SsaType::F64;
    let is_bool = *lhs_ty == SsaType::Bool;
    let signed = *lhs_ty == SsaType::I64 || *rhs_ty == SsaType::I64;
    if is_f64 {
        let opc = match op {
            BinOp::Add | BinOp::WrapAdd => 0xA0, // f64.add
            BinOp::Sub | BinOp::WrapSub => 0xA1, // f64.sub
            BinOp::Mul | BinOp::WrapMul => 0xA2, // f64.mul
            BinOp::Div => 0xA3,                  // f64.div
            BinOp::Eq => 0x61,                   // f64.eq
            BinOp::Ne => 0x62,                   // f64.ne
            BinOp::Lt => 0x63,                   // f64.lt
            BinOp::Gt => 0x64,                   // f64.gt
            BinOp::Le => 0x65,                   // f64.le
            BinOp::Ge => 0x66,                   // f64.ge
            _ => return None,
        };
        out.push(opc);
        return Some(());
    }
    if !native_safe {
        if let Some(index) = helpers.integer(op, signed) {
            out.push(0x10); // call
            write_u32_leb(out, index);
            return Some(());
        }
    }
    // Unsigned division and both remainders already have the right zero
    // trap. WebAssembly rem_s(MIN, -1) returns zero.
    let opc = match op {
        BinOp::Add | BinOp::WrapAdd => 0x7C,
        BinOp::Sub | BinOp::WrapSub => 0x7D,
        BinOp::Mul | BinOp::WrapMul => 0x7E,
        BinOp::Div => {
            if signed {
                0x7F
            } else {
                0x80
            }
        }
        BinOp::Mod => {
            if signed {
                0x81
            } else {
                0x82
            }
        }
        BinOp::BitAnd => {
            if is_bool {
                0x71
            } else {
                0x83
            }
        }
        BinOp::BitOr => {
            if is_bool {
                0x72
            } else {
                0x84
            }
        }
        BinOp::BitXor => {
            if is_bool {
                0x73
            } else {
                0x85
            }
        }
        BinOp::Shl => 0x86,
        BinOp::Shr => {
            if signed {
                0x87
            } else {
                0x88
            }
        }
        BinOp::Eq => {
            if is_bool {
                0x46
            } else {
                0x51
            }
        }
        BinOp::Ne => {
            if is_bool {
                0x47
            } else {
                0x52
            }
        }
        BinOp::Lt => {
            if signed {
                0x53
            } else {
                0x54
            }
        }
        BinOp::Gt => {
            if signed {
                0x55
            } else {
                0x56
            }
        }
        BinOp::Le => {
            if signed {
                0x57
            } else {
                0x58
            }
        }
        BinOp::Ge => {
            if signed {
                0x59
            } else {
                0x5A
            }
        }
        BinOp::And | BinOp::Or => return None,
    };
    out.push(opc);
    Some(())
}

fn emit_wasm_ssa_tree_val(
    vid: ValueId,
    defs: &BTreeMap<ValueId, &crate::opt::ssa::SsaInst>,
    param_map: &BTreeMap<ValueId, u32>,
    val_tys: &BTreeMap<ValueId, SsaType>,
    arithmetic: &mut WasmArithmetic<'_>,
    out: &mut Vec<u8>,
) -> Option<()> {
    if let Some(&pi) = param_map.get(&vid) {
        out.push(0x20); // local.get
        write_u32_leb(out, pi);
        return Some(());
    }
    let inst = defs.get(&vid)?;
    match &inst.op {
        SsaOp::Param(pi, _) => {
            out.push(0x20);
            write_u32_leb(out, *pi as u32);
        }
        SsaOp::ConstInt(n) => {
            out.push(0x42);
            write_i64_sleb(out, *n as i64);
        }
        SsaOp::ConstFloat(f) => {
            out.push(0x44);
            out.extend_from_slice(&f.to_le_bytes());
        }
        SsaOp::ConstBool(b) => {
            out.push(0x41);
            write_i64_sleb(out, i64::from(*b));
        }
        SsaOp::ConstUnit => {
            out.push(0x42);
            write_i64_sleb(out, 0);
        }
        SsaOp::Copy(v) => {
            emit_wasm_ssa_tree_val(*v, defs, param_map, val_tys, arithmetic, out)?;
        }
        SsaOp::Coerce { val, to_ty } => {
            emit_wasm_ssa_tree_val(*val, defs, param_map, val_tys, arithmetic, out)?;
            let to = SsaType::from_type_expr(to_ty);
            emit_wasm_coerce(val_tys.get(val)?, &to, out)?;
        }
        SsaOp::UnaryOp { op, val } => {
            let vty = val_tys.get(val)?;
            match op {
                UnaryOp::Not => {
                    emit_wasm_ssa_tree_val(*val, defs, param_map, val_tys, arithmetic, out)?;
                    out.push(0x45); // i32.eqz
                }
                UnaryOp::Neg if *vty == SsaType::F64 => {
                    emit_wasm_ssa_tree_val(*val, defs, param_map, val_tys, arithmetic, out)?;
                    out.push(0x9A); // f64.neg
                }
                UnaryOp::Neg => {
                    out.push(0x42);
                    write_i64_sleb(out, 0);
                    emit_wasm_ssa_tree_val(*val, defs, param_map, val_tys, arithmetic, out)?;
                    out.push(0x7D); // i64.sub
                }
            }
        }
        SsaOp::BinOp { op, lhs, rhs } => {
            emit_wasm_ssa_tree_val(*lhs, defs, param_map, val_tys, arithmetic, out)?;
            emit_wasm_ssa_tree_val(*rhs, defs, param_map, val_tys, arithmetic, out)?;
            emit_wasm_binop(
                *op,
                val_tys.get(lhs)?,
                val_tys.get(rhs)?,
                *op == BinOp::Div
                    && matches!(defs.get(rhs).map(|v| &v.op), Some(SsaOp::ConstInt(n)) if *n as i64 != -1),
                arithmetic.helpers,
                out,
            )?;
        }
        SsaOp::Select {
            cond,
            then_val,
            else_val,
        } => {
            emit_wasm_ssa_tree_val(*then_val, defs, param_map, val_tys, arithmetic, out)?;
            emit_wasm_ssa_tree_val(*else_val, defs, param_map, val_tys, arithmetic, out)?;
            emit_wasm_ssa_tree_val(*cond, defs, param_map, val_tys, arithmetic, out)?;
            out.push(0x1B); // select
        }
        _ => return None,
    }
    Some(())
}

fn emit_wasm_ssa_inst(
    inst: &crate::opt::ssa::SsaInst,
    val_locals: &BTreeMap<ValueId, u32>,
    val_tys: &BTreeMap<ValueId, SsaType>,
    fn_indices: &BTreeMap<String, u32>,
    fn_defs: &BTreeMap<String, &FnDef>,
    arithmetic: &mut WasmArithmetic<'_>,
    out: &mut Vec<u8>,
) -> Option<()> {
    let get = |v: &ValueId, o: &mut Vec<u8>| -> Option<()> {
        let loc = *val_locals.get(v)?;
        o.push(0x20);
        write_u32_leb(o, loc);
        Some(())
    };
    match &inst.op {
        SsaOp::ConstInt(n) => {
            out.push(0x42);
            write_i64_sleb(out, *n as i64);
        }
        SsaOp::ConstFloat(f) => {
            out.push(0x44);
            out.extend_from_slice(&f.to_le_bytes());
        }
        SsaOp::ConstBool(b) => {
            out.push(0x41);
            write_i64_sleb(out, i64::from(*b));
        }
        SsaOp::ConstUnit => {
            out.push(0x42);
            write_i64_sleb(out, 0);
        }
        SsaOp::Copy(v) => get(v, out)?,
        SsaOp::Coerce { val, to_ty } => {
            get(val, out)?;
            let to = SsaType::from_type_expr(to_ty);
            emit_wasm_coerce(val_tys.get(val)?, &to, out)?;
        }
        SsaOp::UnaryOp { op, val } => {
            let vty = val_tys.get(val)?;
            match op {
                UnaryOp::Not => {
                    get(val, out)?;
                    out.push(0x45); // i32.eqz
                }
                UnaryOp::Neg if *vty == SsaType::F64 => {
                    get(val, out)?;
                    out.push(0x9A); // f64.neg
                }
                UnaryOp::Neg => {
                    out.push(0x42);
                    write_i64_sleb(out, 0);
                    get(val, out)?;
                    out.push(0x7D); // i64.sub
                }
            }
        }
        SsaOp::BinOp { op, lhs, rhs } => {
            get(lhs, out)?;
            get(rhs, out)?;
            emit_wasm_binop(
                *op,
                val_tys.get(lhs)?,
                val_tys.get(rhs)?,
                false,
                arithmetic.helpers,
                out,
            )?;
        }
        SsaOp::Select {
            cond,
            then_val,
            else_val,
        } => {
            get(then_val, out)?;
            get(else_val, out)?;
            get(cond, out)?;
            out.push(0x1B); // select
        }
        SsaOp::Assert { cond, .. } => {
            get(cond, out)?;
            out.extend_from_slice(&TRAP_UNLESS);
            out.push(0x42);
            write_i64_sleb(out, 0);
        }
        SsaOp::GlobalClockNow => {
            out.push(0x10);
            write_u32_leb(out, arithmetic.helpers.clock_now());
        }
        SsaOp::Call { callee, args, .. } => {
            let target_idx = *fn_indices.get(callee)?;
            let callee_def = fn_defs.get(callee)?;
            for (i, (_, av)) in args.iter().enumerate() {
                get(av, out)?;
                if let Some(p) = callee_def.params.get(i) {
                    let to = SsaType::from_type_expr(&p.ty);
                    emit_wasm_coerce(val_tys.get(av)?, &to, out)?;
                }
            }
            out.push(0x10);
            write_u32_leb(out, target_idx);
        }
        _ => return None,
    }
    Some(())
}

/// The functions of `m` that the host may call. It can read what they return, so a function with a
/// `Secret` in its type is not one. This needs `m` as it was written, because specialization
/// removes the labels and adds functions.
fn public_fns(m: &Module) -> BTreeSet<&str> {
    let aliases: BTreeMap<_, _> = m
        .items
        .iter()
        .filter_map(|item| match item {
            Item::TypeAlias(alias) => Some((alias.name.as_str(), &alias.base_ty)),
            _ => None,
        })
        .collect();
    let is_public = |ty: &TypeExpr| {
        let (mut ty, mut names) = (ty, 0);
        loop {
            ty = match ty {
                TypeExpr::Secret(..) => return false,
                TypeExpr::Tainted(inner) => inner,
                TypeExpr::Named(name) => match aliases.get(name.as_str()) {
                    // Only the checker refuses a cycle of aliases.
                    Some(base) if names < aliases.len() => {
                        names += 1;
                        base
                    }
                    _ => return true,
                },
                _ => return true,
            };
        }
    };
    let fns = m.items.iter().filter_map(|item| match item {
        Item::Fn(f) => Some(f),
        _ => None,
    });
    fns.filter(|f| is_public(&f.ret_ty) && f.params.iter().all(|p| is_public(&p.ty)))
        .map(|f| f.name.as_str())
        .collect()
}

fn is_wasm_compilable_fn(f: &FnDef) -> bool {
    let params_ok = f
        .params
        .iter()
        .all(|p| p.mode != ParamMode::Mut && is_wasm_scalar_ty(&p.ty));
    params_ok && is_wasm_scalar_ty(&f.ret_ty)
}

fn is_wasm_str_abi_fn(f: &FnDef) -> bool {
    if f.origin_module
        .as_deref()
        .is_some_and(|o| o.starts_with("<stdlib>/"))
    {
        return false;
    }
    let params_ok = f
        .params
        .iter()
        .all(|p| p.mode != ParamMode::Mut && is_wasm_str_abi_ty(&p.ty));
    params_ok && is_wasm_str_abi_ty(&f.ret_ty)
}

fn is_wasm_str_abi_ty(ty: &TypeExpr) -> bool {
    match ty {
        TypeExpr::Str => true,
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => is_wasm_str_abi_ty(inner),
        _ => is_wasm_scalar_ty(ty),
    }
}

fn is_wasm_scalar_ty(ty: &TypeExpr) -> bool {
    match ty {
        TypeExpr::U64
        | TypeExpr::I64
        | TypeExpr::F64
        | TypeExpr::Bool
        | TypeExpr::Unit
        | TypeExpr::Key(_) => true,
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => is_wasm_scalar_ty(inner),
        _ => false,
    }
}

fn wasm_val_ty(ty: &TypeExpr) -> u8 {
    match ty {
        TypeExpr::Bool => VAL_I32,
        TypeExpr::F64 => VAL_F64,
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => wasm_val_ty(inner),
        _ => VAL_I64,
    }
}

pub(super) fn write_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
    out.push(id);
    write_u32_leb(out, payload.len() as u32);
    out.extend_from_slice(payload);
}

pub(super) fn write_str(out: &mut Vec<u8>, s: &str) {
    write_u32_leb(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

fn write_import_func(out: &mut Vec<u8>, module: &str, field: &str, type_idx: u32) {
    write_str(out, module);
    write_str(out, field);
    out.push(0x00); // func import kind
    write_u32_leb(out, type_idx);
}

fn write_export(out: &mut Vec<u8>, name: &str, kind: u8, idx: u32) {
    write_str(out, name);
    out.push(kind);
    write_u32_leb(out, idx);
}

pub(super) fn write_u32_leb(out: &mut Vec<u8>, mut val: u32) {
    loop {
        let mut byte = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if val == 0 {
            break;
        }
    }
}

pub(super) fn write_i64_sleb(out: &mut Vec<u8>, mut val: i64) {
    loop {
        let byte = (val & 0x7F) as u8;
        val >>= 7;
        let done = (val == 0 && (byte & 0x40) == 0) || (val == -1 && (byte & 0x40) != 0);
        if done {
            out.push(byte);
            break;
        } else {
            out.push(byte | 0x80);
        }
    }
}

#[cfg(test)]
mod tests;
