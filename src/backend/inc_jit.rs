//! Incremental JIT and resident Axiom daemon.
//!
//! Inline requests can reuse the last successfully checked source and linked image.
//! Execution still gets a fresh mapping and runtime. Path requests reload imports.
//! Edits reuse individual functions by semantic key and relink call sites.

use crate::ast::*;
use crate::backend::codegen_arm64::{compile_single_fn_arm64_jit, JitValue};
use crate::backend::codegen_x86_64::compile_single_fn_x86_64_jit;
use crate::backend::table::codegen_keys;
use crate::frontend::fn_key::Digest;
use crate::opt::mono::specialize_module;
use crate::opt::ssa::SsaLowering;
use crate::verify::incremental::{IncrementalCheckReport, IncrementalDb, ModuleInput};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct IncrementalRunResult {
    pub value: JitValue,
    pub total_fns: usize,
    pub cache_hits: usize,
    pub recompiled_fns: usize,
    pub parallel_threads: usize,
    pub ssa_direct_fns: usize,
    pub loops_unrolled: usize,
    pub code_units: usize, // ARM64 words or x86_64 bytes
    pub compile_us: u128,
    pub exec_ns: u128,
    pub total_us: u128,
}

/// Code of one function: ARM64 words or x86_64 bytes.
struct CachedFn<T> {
    key: Digest,
    code: Vec<T>,
    call_patches: Vec<(usize, String)>,
    loops_unrolled: usize,
    /// Keeps heap `CString` addresses embedded in JIT Full-SSA code alive while cached.
    _pinned_strings: Vec<std::ffi::CString>,
}

#[derive(Default)]
pub struct IncrementalJitEngine {
    arm64_cache: HashMap<String, CachedFn<u32>>,
    x86_cache: HashMap<String, CachedFn<u8>>,
    // Linked images can refer to strings owned by CachedFn. Invalidate before
    // either public compile entry can replace any of those functions.
    linked: Option<(Weak<str>, NativeImage)>,
    pub total_runs: usize,
    pub cumulative_cache_hits: usize,
    pub cumulative_recompiles: usize,
}

struct Refreshed {
    fn_names: Vec<String>,
    main_tag: u8,
    cache_hits: usize,
    recompiled: usize,
    parallel_threads: usize,
}

fn module_needs_specialization(module: &Module) -> bool {
    module.items.iter().any(|it| match it {
        Item::Impl(_) => true,
        Item::Fn(f) => !f.type_params.is_empty(),
        Item::Struct(s) => !s.type_params.is_empty(),
        _ => false,
    })
}

/// Bring `cache` up to date for every function of `module`, compiling only those whose key
/// changed — supporting BOTH SSA-Direct and Full-SSA functions (structs, Vec, Map, Bytes, str)
/// with multi-core parallel compilation when `>= 8` functions are dirty.
/// `None` means a function requires the full module JIT compiler (e.g., `@memo` or `spawn`).
fn refresh<T: Send>(
    cache: &mut HashMap<String, CachedFn<T>>,
    module: &Module,
    emit: impl Fn(&Module, &SsaLowering, &FnDef, Digest) -> Result<Option<CachedFn<T>>, String> + Sync,
) -> Result<Option<Refreshed>, String> {
    let specialized: Cow<'_, Module> = if module_needs_specialization(module) {
        let mut owned = module.clone();
        let _ = specialize_module(&mut owned);
        Cow::Owned(owned)
    } else {
        Cow::Borrowed(module)
    };
    let active = specialized.as_ref();

    let fns: Vec<&FnDef> = active
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) if f.type_params.is_empty() => Some(f),
            _ => None,
        })
        .collect();
    if fns.is_empty() {
        return Ok(None);
    }
    let main_fn = fns
        .iter()
        .find(|f| f.name == "main")
        .ok_or("incremental JIT requires `fn main()`")?;
    let main_tag = main_kind_tag_of(&main_fn.ret_ty);

    let lowering = SsaLowering::new(active);
    // `cache` is by name. As in the linked code, the last function with a name wins.
    let keys: HashMap<&str, Digest> = codegen_keys(active, |name| lowering.is_pure(name))
        .into_iter()
        .map(|k| (k.name, k.key))
        .collect();
    let key_of = |f: &FnDef| keys[f.name.as_str()];
    let dirty: Vec<&FnDef> = fns
        .iter()
        .copied()
        .filter(|f| cache.get(&f.name).is_none_or(|hit| hit.key != key_of(f)))
        .collect();
    let compile = |f: &&FnDef| emit(active, &lowering, f, key_of(f));

    let mut parallel_threads = 1;
    let compiled: Vec<Result<Option<CachedFn<T>>, String>> = if dirty.len() < 8 {
        dirty.iter().map(compile).collect()
    } else {
        parallel_threads = std::thread::available_parallelism()
            .map_or(4, |n| n.get())
            .min(dirty.len())
            .min(16);
        std::thread::scope(|s| {
            let handles: Vec<_> = dirty
                .chunks(dirty.len().div_ceil(parallel_threads))
                .map(|chunk| s.spawn(|| chunk.iter().map(compile).collect::<Vec<_>>()))
                .collect();
            let chunks: Vec<_> = handles.into_iter().map(|h| h.join()).collect();
            let chunks: Result<Vec<_>, _> = chunks.into_iter().collect();
            chunks.map_err(|_| "incremental JIT worker panicked")
        })?
        .into_iter()
        .flatten()
        .collect()
    };

    let mut complete = true;
    for (f, res) in dirty.iter().zip(compiled) {
        match res {
            Ok(Some(code)) => {
                cache.insert(f.name.clone(), code);
            }
            Ok(None) | Err(_) => complete = false,
        }
    }
    let recompiled = dirty.len();
    let fn_names: Vec<String> = fns.iter().map(|f| f.name.clone()).collect();
    Ok(complete.then(|| Refreshed {
        cache_hits: fn_names.len() - recompiled,
        fn_names,
        main_tag,
        recompiled,
        parallel_threads,
    }))
}

fn main_kind_tag_of(ty: &TypeExpr) -> u8 {
    match ty {
        TypeExpr::I64 => 1,
        TypeExpr::F64 => 2,
        TypeExpr::Bool => 3,
        _ => 0,
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
type NativeUnit = u32;
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
type NativeUnit = u8;

type Compiled<C> = (C, u8, usize, usize, usize, usize, usize);
type IncCompiledOutput<T> = Compiled<Vec<T>>;
type NativeImage = Compiled<Arc<Vec<NativeUnit>>>;

impl IncrementalJitEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Incrementally compile a module to linked ARM64 JIT machine words using function-level
    /// CSG hashing + multi-core parallel compilation for dirty SSA-Direct & Full-SSA functions.
    /// Returns `Ok(None)` only if a function needs `@memo`, outlined workers, or standalone helpers.
    pub fn compile_arm64_incremental(
        &mut self,
        module: &Module,
    ) -> Result<Option<IncCompiledOutput<u32>>, String> {
        self.linked = None;
        let Some(Refreshed {
            fn_names,
            main_tag,
            cache_hits,
            recompiled,
            parallel_threads,
        }) = refresh(&mut self.arm64_cache, module, |m, lowering, f, key| {
            let Some(c) = compile_single_fn_arm64_jit(m, lowering, f, &key)? else {
                return Ok(None);
            };
            Ok(Some(CachedFn {
                key,
                code: c.words,
                call_patches: c.call_patches,
                loops_unrolled: c.loops_unrolled,
                _pinned_strings: c.pinned_strings,
            }))
        })?
        else {
            return Ok(None);
        };

        // Assemble final machine-code buffer via O(N) memcpy + O(K) BL relocation patching!
        let total_words: usize = 4 + fn_names
            .iter()
            .map(|name| self.arm64_cache[name].code.len())
            .sum::<usize>();
        let mut words = Vec::with_capacity(total_words);
        let mut fn_offsets: HashMap<&str, usize> = HashMap::with_capacity(fn_names.len());
        let mut all_patches: Vec<(usize, &str)> = Vec::new();
        let mut loops_unrolled = 0usize;

        // C-ABI entry stub: STP X29, X30, [SP, #-16]!; BL main; LDP X29, X30, [SP], #16; RET
        words.push(0xa9bf_7bfd);
        let main_bl_site = words.len();
        words.push(0x9400_0000);
        words.push(0xa8c1_7bfd);
        words.push(0xd65f_03c0);

        for name in &fn_names {
            let entry = &self.arm64_cache[name];
            let base = words.len();
            fn_offsets.insert(name.as_str(), base);
            words.extend_from_slice(&entry.code);
            for (rel, callee) in &entry.call_patches {
                all_patches.push((base + *rel, callee.as_str()));
            }
            loops_unrolled += entry.loops_unrolled;
        }

        // Patch BL main & all inter-function BL relocations!
        for fault in super::integer::Fault::ALL {
            if all_patches.iter().any(|(_, name)| *name == fault.label()) {
                fn_offsets.insert(fault.label(), words.len());
                super::codegen_ssa_arm64::jit_fault_stub(&mut words, fault);
            }
        }
        let main_off = *fn_offsets
            .get("main")
            .ok_or_else(|| "missing `main` offset".to_string())?;
        let main_delta = (main_off as isize - main_bl_site as isize) as i32;
        words[main_bl_site] = 0x9400_0000 | ((main_delta as u32) & 0x03ff_ffff);

        for (site, callee) in all_patches {
            let target = *fn_offsets
                .get(callee)
                .ok_or_else(|| format!("unresolved incremental call target `{}`", callee))?;
            let delta = (target as isize - site as isize) as i32;
            words[site] = 0x9400_0000 | ((delta as u32) & 0x03ff_ffff);
        }

        self.cumulative_cache_hits += cache_hits;
        self.cumulative_recompiles += recompiled;
        Ok(Some((
            words,
            main_tag,
            fn_names.len(),
            cache_hits,
            recompiled,
            parallel_threads,
            loops_unrolled,
        )))
    }

    /// Incrementally compile a module to linked x86_64 SysV AMD64 JIT machine bytes using
    /// function-level CSG hashing + multi-core parallel compilation for dirty SSA-Direct & Full-SSA functions.
    pub fn compile_x86_64_incremental(
        &mut self,
        module: &Module,
    ) -> Result<Option<IncCompiledOutput<u8>>, String> {
        self.linked = None;
        let Some(Refreshed {
            fn_names,
            main_tag,
            cache_hits,
            recompiled,
            parallel_threads,
        }) = refresh(&mut self.x86_cache, module, |m, lowering, f, key| {
            let Some(c) = compile_single_fn_x86_64_jit(m, lowering, f, &key)? else {
                return Ok(None);
            };
            Ok(Some(CachedFn {
                key,
                code: c.bytes,
                call_patches: c.call_patches,
                loops_unrolled: c.loops_unrolled,
                _pinned_strings: c.pinned_strings,
            }))
        })?
        else {
            return Ok(None);
        };

        let total_bytes: usize = 16
            + fn_names
                .iter()
                .map(|name| self.x86_cache[name].code.len())
                .sum::<usize>();
        let mut bytes = Vec::with_capacity(total_bytes);
        let mut fn_offsets: HashMap<&str, usize> = HashMap::with_capacity(fn_names.len());
        let mut all_patches: Vec<(usize, &str)> = Vec::new();
        let mut loops_unrolled = 0usize;

        // C-ABI entry stub: SUB RSP, 8; CALL main; ADD RSP, 8; RET
        bytes.extend_from_slice(&[0x48, 0x83, 0xec, 0x08, 0xe8]);
        let main_rel = bytes.len();
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        bytes.extend_from_slice(&[0x48, 0x83, 0xc4, 0x08, 0xc3]);

        for name in &fn_names {
            let entry = &self.x86_cache[name];
            let base = bytes.len();
            fn_offsets.insert(name.as_str(), base);
            bytes.extend_from_slice(&entry.code);
            for (rel, callee) in &entry.call_patches {
                all_patches.push((base + *rel, callee.as_str()));
            }
            loops_unrolled += entry.loops_unrolled;
        }

        for fault in super::integer::Fault::ALL {
            if all_patches.iter().any(|(_, name)| *name == fault.label()) {
                fn_offsets.insert(fault.label(), bytes.len());
                super::codegen_ssa_x86_64::jit_fault_stub(&mut bytes, fault);
            }
        }
        let main_off = *fn_offsets
            .get("main")
            .ok_or_else(|| "missing `main` offset".to_string())?;
        let rmain = (main_off as isize) - ((main_rel + 4) as isize);
        bytes[main_rel..main_rel + 4].copy_from_slice(&(rmain as i32).to_le_bytes());

        for (site, callee) in all_patches {
            let target = *fn_offsets
                .get(callee)
                .ok_or_else(|| format!("unresolved incremental call target `{}`", callee))?;
            let rel = (target as isize) - ((site + 4) as isize);
            bytes[site..site + 4].copy_from_slice(&(rel as i32).to_le_bytes());
        }

        self.cumulative_cache_hits += cache_hits;
        self.cumulative_recompiles += recompiled;
        Ok(Some((
            bytes,
            main_tag,
            fn_names.len(),
            cache_hits,
            recompiled,
            parallel_threads,
            loops_unrolled,
        )))
    }

    /// Incrementally compile & execute a module natively in-process (`MAP_JIT` on Apple Silicon,
    /// `mmap(RWX)` on Linux x86_64), seamlessly falling back to the full JIT compiler for
    /// non-SSA-direct modules (GPU, HttpRouter, GGUF, etc.)!
    pub fn run_incremental(&mut self, module: &Module) -> Result<IncrementalRunResult, String> {
        self.run_impl(ModuleInput::Borrowed(module))
    }

    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    fn prepare_native(
        &mut self,
        input: &mut ModuleInput<'_>,
    ) -> Result<Option<NativeImage>, String> {
        if let (ModuleInput::Inline { source: owner, .. }, Some((previous, image))) =
            (&*input, &self.linked)
        {
            if previous.ptr_eq(&Arc::downgrade(owner)) {
                self.cumulative_cache_hits += image.2;
                return Ok(Some(image.clone()));
            }
        }
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        let built = self.compile_arm64_incremental(input.module()?)?;
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        let built = self.compile_x86_64_incremental(input.module()?)?;
        let Some((code, tag, n, hits, dirty, threads, loops)) = built else {
            return Ok(None);
        };
        let code = Arc::new(code);
        if let ModuleInput::Inline { source: owner, .. } = input {
            let warm = (code.clone(), tag, n, n, 0, 1, loops);
            self.linked = Some((Arc::downgrade(owner), warm));
        }
        Ok(Some((code, tag, n, hits, dirty, threads, loops)))
    }

    fn run_impl(&mut self, mut input: ModuleInput<'_>) -> Result<IncrementalRunResult, String> {
        self.total_runs += 1;
        let t_total = Instant::now();

        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            use std::ffi::c_void;
            const PROT_READ: i32 = 1;
            const PROT_WRITE: i32 = 2;
            const PROT_EXEC: i32 = 4;
            const MAP_PRIVATE: i32 = 0x0002;
            const MAP_ANON: i32 = 0x1000;
            const MAP_JIT: i32 = 0x0800;

            extern "C" {
                fn mmap(
                    addr: *mut c_void,
                    len: usize,
                    prot: i32,
                    flags: i32,
                    fd: i32,
                    offset: i64,
                ) -> *mut c_void;
                fn munmap(addr: *mut c_void, len: usize) -> i32;
                fn pthread_jit_write_protect_np(enabled: i32);
                fn sys_icache_invalidate(start: *mut c_void, len: usize);
            }

            let t_comp = Instant::now();
            if let Some((
                words,
                main_tag,
                total_fns,
                cache_hits,
                recompiled_fns,
                parallel_threads,
                loops_unrolled,
            )) = self.prepare_native(&mut input)?
            {
                let compile_us = t_comp.elapsed().as_micros();
                let code_bytes = words.len() * 4;
                let map_sz = code_bytes.max(16).div_ceil(16384) * 16384;
                let map_failed = (!0usize) as *mut c_void;
                let ptr = unsafe {
                    mmap(
                        std::ptr::null_mut(),
                        map_sz,
                        PROT_READ | PROT_WRITE | PROT_EXEC,
                        MAP_PRIVATE | MAP_ANON | MAP_JIT,
                        -1,
                        0,
                    )
                };
                if ptr == map_failed || ptr.is_null() {
                    return Err("MAP_JIT mmap failed in IncrementalJitEngine".into());
                }
                let raw_ret;
                let exec_ns: u128;
                unsafe {
                    pthread_jit_write_protect_np(0);
                    std::ptr::copy_nonoverlapping(
                        words.as_ptr() as *const u8,
                        ptr as *mut u8,
                        code_bytes,
                    );
                    pthread_jit_write_protect_np(1);
                    sys_icache_invalidate(ptr, code_bytes);
                    let entry: extern "C" fn() -> u64 = std::mem::transmute(ptr);
                    let t_exec = Instant::now();
                    raw_ret = crate::backend::jit_rt::checked_entry(entry);
                    exec_ns = t_exec.elapsed().as_nanos();
                    munmap(ptr, map_sz);
                }
                let raw_ret = raw_ret?;
                let value = match main_tag {
                    1 => JitValue::I64(raw_ret as i64),
                    2 => JitValue::F64(f64::from_bits(raw_ret)),
                    3 => JitValue::Bool(raw_ret != 0),
                    _ => JitValue::U64(raw_ret),
                };
                return Ok(IncrementalRunResult {
                    value,
                    total_fns,
                    cache_hits,
                    recompiled_fns,
                    parallel_threads,
                    ssa_direct_fns: total_fns,
                    loops_unrolled,
                    code_units: words.len(),
                    compile_us,
                    exec_ns,
                    total_us: t_total.elapsed().as_micros(),
                });
            }
        }

        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            use std::ffi::c_void;
            const PROT_READ: i32 = 1;
            const PROT_WRITE: i32 = 2;
            const PROT_EXEC: i32 = 4;
            const MAP_PRIVATE: i32 = 0x02;
            const MAP_ANONYMOUS: i32 = 0x20;

            extern "C" {
                fn mmap(
                    addr: *mut c_void,
                    len: usize,
                    prot: i32,
                    flags: i32,
                    fd: i32,
                    offset: i64,
                ) -> *mut c_void;
                fn munmap(addr: *mut c_void, len: usize) -> i32;
            }

            let t_comp = Instant::now();
            if let Some((
                bytes,
                main_tag,
                total_fns,
                cache_hits,
                recompiled_fns,
                parallel_threads,
                loops_unrolled,
            )) = self.prepare_native(&mut input)?
            {
                let compile_us = t_comp.elapsed().as_micros();
                let map_sz = bytes.len().max(16).div_ceil(4096) * 4096;
                let map_failed = (!0usize) as *mut c_void;
                let ptr = unsafe {
                    mmap(
                        std::ptr::null_mut(),
                        map_sz,
                        PROT_READ | PROT_WRITE | PROT_EXEC,
                        MAP_PRIVATE | MAP_ANONYMOUS,
                        -1,
                        0,
                    )
                };
                if ptr == map_failed || ptr.is_null() {
                    return Err("mmap(RWX) failed in IncrementalJitEngine".into());
                }
                let raw_ret;
                let exec_ns: u128;
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
                    let entry: extern "C" fn() -> u64 = std::mem::transmute(ptr);
                    let t_exec = Instant::now();
                    raw_ret = crate::backend::jit_rt::checked_entry(entry);
                    exec_ns = t_exec.elapsed().as_nanos();
                    munmap(ptr, map_sz);
                }
                let raw_ret = raw_ret?;
                let value = match main_tag {
                    1 => JitValue::I64(raw_ret as i64),
                    2 => JitValue::F64(f64::from_bits(raw_ret)),
                    3 => JitValue::Bool(raw_ret != 0),
                    _ => JitValue::U64(raw_ret),
                };
                return Ok(IncrementalRunResult {
                    value,
                    total_fns,
                    cache_hits,
                    recompiled_fns,
                    parallel_threads,
                    ssa_direct_fns: total_fns,
                    loops_unrolled,
                    code_units: bytes.len(),
                    compile_us,
                    exec_ns,
                    total_us: t_total.elapsed().as_micros(),
                });
            }
        }

        // Seamless fallback to full JIT compiler (supports Metal 3 GPU, pthreads, GGUF, HttpRouter!)
        let module = input.module()?;
        let res = crate::backend::codegen_x86_64::jit_run_native(module)?;
        Ok(IncrementalRunResult {
            value: res.value,
            total_fns: module
                .items
                .iter()
                .filter(|it| matches!(it, Item::Fn(_)))
                .count(),
            cache_hits: res.fn_cache_hits,
            recompiled_fns: 0,
            parallel_threads: 1,
            ssa_direct_fns: res.ssa_direct_fns,
            loops_unrolled: res.ssa_loops_unrolled,
            code_units: res.insn_count,
            compile_us: res.compile_us,
            exec_ns: res.exec_ns,
            total_us: t_total.elapsed().as_micros(),
        })
    }
}

/// Zero-Cold-Start Resident Compilation Engine (`axiomd`):
/// Keeps warm function-level CSG JIT cache + warm Z3 early-cutoff IncrementalDb in memory!
pub struct AxiomDaemonEngine {
    pub jit: IncrementalJitEngine,
    pub verify_db: crate::verify::incremental::IncrementalDb,
}

impl Default for AxiomDaemonEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AxiomDaemonEngine {
    pub fn new() -> Self {
        Self {
            jit: IncrementalJitEngine::new(),
            verify_db: crate::verify::incremental::IncrementalDb::new(),
        }
    }

    pub fn load_cache_from_dir(&mut self, dir: &std::path::Path) {
        self.verify_db = crate::verify::incremental::IncrementalDb::load_from_dir(dir);
    }

    pub fn save_cache_to_dir(&self, dir: &std::path::Path) -> Result<(), String> {
        self.verify_db.save_to_dir(dir)
    }

    pub fn run_source(&mut self, source: &str) -> Result<IncrementalRunResult, String> {
        let (m, report) = self.verify_db.check_source(source)?;
        if report.tier0.has_errors() {
            return Err(format!("Tier 0 errors: {:?}", report.tier0.diagnostics));
        }
        if let Some(v) = report
            .verifications
            .iter()
            .find(|v| v.status.blocks_codegen())
        {
            return Err(format!("{}: {}", v.fn_name, v.status.as_str()));
        }
        self.jit.run_impl(m)
    }

    pub fn check_source_incremental(
        &mut self,
        source: &str,
    ) -> Result<IncrementalCheckReport, String> {
        let (_, report) = self.verify_db.check_source(source)?;
        Ok(Arc::unwrap_or_clone(report))
    }

    fn check_request(
        db: &mut IncrementalDb,
        request: &crate::json::Value,
    ) -> Result<(ModuleInput<'static>, Arc<IncrementalCheckReport>), String> {
        if let Some(path) = request.get("path").and_then(crate::json::Value::as_str) {
            let ws = crate::frontend::workspace::load_workspace(std::path::Path::new(path))?;
            let report = db.check_incremental(&ws.merged);
            Ok((ModuleInput::Loaded(ws.merged), Arc::new(report)))
        } else {
            let src = request
                .get("source")
                .and_then(crate::json::Value::as_str)
                .unwrap_or_default();
            db.check_source(src)
        }
    }

    /// Dispatch a single JSON-line daemon request (`run` | `check` | `test` | `repo_map` | `stats` | `shutdown`).
    /// Returns `(json_line_with_newline, should_shutdown)`.
    pub fn handle_request_line(&mut self, line: &str) -> (String, bool) {
        let request = crate::json::parse(line).unwrap_or(crate::json::Value::Null);
        let cmd = request
            .get("cmd")
            .and_then(crate::json::Value::as_str)
            .unwrap_or_default();
        match cmd {
            "run" => match Self::check_request(&mut self.verify_db, &request) {
                Ok((m, report)) => {
                    if report.tier0.has_errors() {
                        return (
                            format!(
                                "{{\"ok\":false,\"error\":{}}}\n",
                                crate::util::json::esc(&format!(
                                    "Tier 0 errors: {:?}",
                                    report.tier0.diagnostics
                                ))
                            ),
                            false,
                        );
                    }
                    if let Some(v) = report
                        .verifications
                        .iter()
                        .find(|v| v.status.blocks_codegen())
                    {
                        return (
                            format!(
                                "{{\"ok\":false,\"error\":{}}}\n",
                                crate::util::json::esc(&format!(
                                    "{}: {}",
                                    v.fn_name,
                                    v.status.as_str()
                                ))
                            ),
                            false,
                        );
                    }
                    match self.jit.run_impl(m) {
                        Ok(r) => (
                            format!(
                                "{{\"ok\":true,\"value\":{},\"compile_us\":{},\"exec_ns\":{},\"cache_hits\":{},\"recompiled_fns\":{},\"parallel_threads\":{},\"z3_cache_hits\":{},\"z3_invocations\":{}}}\n",
                                crate::util::json::esc(&r.value.display()),
                                r.compile_us,
                                r.exec_ns,
                                r.cache_hits,
                                r.recompiled_fns,
                                r.parallel_threads,
                                report.cache_hits,
                                report.z3_invocations
                            ),
                            false,
                        ),
                        Err(e) => (
                            format!(
                                "{{\"ok\":false,\"error\":{}}}\n",
                                crate::util::json::esc(&e)
                            ),
                            false,
                        ),
                    }
                }
                Err(e) => (
                    format!(
                        "{{\"ok\":false,\"error\":{}}}\n",
                        crate::util::json::esc(&e)
                    ),
                    false,
                ),
            },
            "check" => match Self::check_request(&mut self.verify_db, &request) {
                Ok((_, rep)) => {
                    let proven = rep
                        .verifications
                        .iter()
                        .filter(|v| v.status == crate::verify::smt::VerifyStatus::Proven)
                        .count();
                    let failed = rep
                        .verifications
                        .iter()
                        .filter(|v| v.status.blocks_codegen())
                        .count();
                    let ok = !rep.tier0.has_errors() && failed == 0;
                    (
                        format!(
                            "{{\"ok\":{},\"module\":{},\"tier0_errors\":{},\"proven\":{},\"failed\":{},\"z3_cache_hits\":{},\"z3_invocations\":{},\"early_cutoffs\":{},\"elapsed_us\":{}}}\n",
                            ok,
                            crate::util::json::esc(&rep.module_name),
                            rep.tier0.diagnostics.len(),
                            proven,
                            failed,
                            rep.cache_hits,
                            rep.z3_invocations,
                            rep.early_cutoffs,
                            rep.elapsed_us
                        ),
                        false,
                    )
                }
                Err(e) => (
                    format!(
                        "{{\"ok\":false,\"error\":{}}}\n",
                        crate::util::json::esc(&e)
                    ),
                    false,
                ),
            },
            "test" => match Self::check_request(&mut self.verify_db, &request) {
                Ok((mut input, rep)) => {
                    let t0 = Instant::now();
                    let z3_failed = rep
                        .verifications
                        .iter()
                        .filter(|v| v.status.blocks_codegen())
                        .count();
                    if rep.tier0.has_errors() || z3_failed > 0 {
                        return (
                            format!(
                                "{{\"ok\":false,\"tier0_errors\":{},\"z3_failed\":{},\"z3_cache_hits\":{},\"z3_invocations\":{},\"elapsed_us\":{}}}\n",
                                rep.tier0.diagnostics.len(),
                                z3_failed,
                                rep.cache_hits,
                                rep.z3_invocations,
                                rep.elapsed_us + t0.elapsed().as_micros()
                            ),
                            false,
                        );
                    }
                    let m = match input.module() {
                        Ok(m) => m,
                        Err(e) => return (format!("{{\"ok\":false,\"error\":{}}}\n",crate::util::json::esc(&e)),false),
                    };
                    let mut passed = 0usize;
                    let mut failed = 0usize;
                    for item in &m.items {
                        if let Item::Test(t) = item {
                            let mut interp =
                                crate::runtime::Interpreter::new(m, 0xA10_7E57);
                            if interp.run_test(t).is_ok() {
                                passed += 1;
                            } else {
                                failed += 1;
                            }
                        }
                    }
                    (
                        format!(
                            "{{\"ok\":{},\"passed\":{},\"failed\":{},\"z3_cache_hits\":{},\"z3_invocations\":{},\"early_cutoffs\":{},\"elapsed_us\":{}}}\n",
                            failed == 0,
                            passed,
                            failed,
                            rep.cache_hits,
                            rep.z3_invocations,
                            rep.early_cutoffs,
                            rep.elapsed_us + t0.elapsed().as_micros()
                        ),
                        false,
                    )
                }
                Err(e) => (
                    format!(
                        "{{\"ok\":false,\"error\":{}}}\n",
                        crate::util::json::esc(&e)
                    ),
                    false,
                ),
            },
            "repo_map" => {
                let path = request.get("path").and_then(crate::json::Value::as_str).unwrap_or(".");
                match crate::ai::superopt::build_repo_spec_index(std::path::Path::new(path)) {
                    Ok(idx) => {
                        let body = crate::ai::superopt::render_repo_spec_json(&idx)
                            .replace('\n', " ");
                        (format!("{{\"ok\":true,\"repo_map\":{body}}}\n"), false)
                    }
                    Err(e) => (
                        format!(
                            "{{\"ok\":false,\"error\":{}}}\n",
                            crate::util::json::esc(&e)
                        ),
                        false,
                    ),
                }
            }
            "stats" => (
                format!(
                    "{{\"ok\":true,\"total_runs\":{},\"cumulative_cache_hits\":{},\"cumulative_recompiles\":{},\"verify_cache_entries\":{}}}\n",
                    self.jit.total_runs,
                    self.jit.cumulative_cache_hits,
                    self.jit.cumulative_recompiles,
                    self.verify_db.cache_len()
                ),
                false,
            ),
            "shutdown" => (
                "{\"ok\":true,\"status\":\"shutting_down\"}\n".to_string(),
                true,
            ),
            _ => (
                "{\"ok\":false,\"error\":\"unknown axiomd cmd (use run|check|test|repo_map|stats|shutdown)\"}\n"
                    .to_string(),
                false,
            ),
        }
    }

    /// Run a local Unix Domain Socket JSON-line server (`axiom daemon --socket <path>`).
    #[cfg(unix)]
    pub fn serve_unix_socket(&mut self, socket_path: &std::path::Path) -> Result<(), String> {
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
            let (resp, shutdown) = self.handle_request_line(&line);
            let _ = stream.write_all(resp.as_bytes());
            if shutdown {
                break;
            }
        }
        let _ = std::fs::remove_file(socket_path);
        Ok(())
    }
}

/// Send a single JSON-line request to a running `axiomd` Unix socket, returning the reply line.
#[cfg(unix)]
pub fn try_query_daemon(socket_path: &std::path::Path, request_json: &str) -> Option<String> {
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
