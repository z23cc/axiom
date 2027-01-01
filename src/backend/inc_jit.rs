//! Incremental JIT.
//!
//! Inline requests can reuse the last successfully checked source and linked image.
//! Each invocation still starts a fresh runtime. Path requests reload imports.
//! Edits reuse individual functions by semantic key and relink call sites.

use crate::ast::*;
use crate::backend::codegen_arm64::{JitValue, compile_single_fn_arm64_jit};
use crate::backend::codegen_x86_64::compile_single_fn_x86_64_jit;
use crate::backend::jit_rt::JitError;
use crate::backend::table::codegen_keys;
use crate::frontend::fn_key::Digest;
use crate::opt::mono::specialize_native;
use crate::opt::ssa::SsaLowering;
use crate::verify::incremental::ModuleInput;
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
    entry_tag: u8,
    cache_hits: usize,
    recompiled: usize,
    parallel_threads: usize,
}

/// Bring `cache` up to date for every function of `module`, compiling only those whose key
/// changed — supporting BOTH SSA-Direct and Full-SSA functions (structs, Vec, Map, Bytes, str)
/// with multi-core parallel compilation when `>= 8` functions are dirty.
/// `None` means a function requires the full module JIT compiler (e.g., `@memo` or `spawn`).
fn refresh<T: Send>(
    cache: &mut HashMap<String, CachedFn<T>>,
    module: &Module,
    entry: &str,
    emit: impl Fn(&Module, &SsaLowering, &FnDef, Digest) -> Result<Option<CachedFn<T>>, String> + Sync,
) -> Result<Option<Refreshed>, String> {
    // Not an optimization. It checks the arguments of calls, inserts the drops and gives the
    // meaning of the language to constructs that `SsaLowering` would read differently.
    let mut active = module.clone();
    specialize_native(&mut active);
    let active = &active;
    let entry_tag = super::jit_entry_kind(active, entry)?;

    let fns: Vec<&FnDef> = active
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) if f.type_params.is_empty() => Some(f),
            _ => None,
        })
        .collect();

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
            let width = dirty.len() / parallel_threads;
            let extra = dirty.len() % parallel_threads;
            let handles: Vec<_> = (0..parallel_threads)
                .map(|worker| {
                    let start = worker * width + worker.min(extra);
                    let len = width + usize::from(worker < extra);
                    let chunk = &dirty[start..start + len];
                    let compile = &compile;
                    let work = move || chunk.iter().map(compile).collect::<Vec<_>>();
                    let thread = crate::parser::pass_thread().spawn_scoped(s, work);
                    thread.expect("start a codegen thread")
                })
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
        entry_tag,
        recompiled,
        parallel_threads,
    }))
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
type NativeUnit = u32;
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
type NativeUnit = u8;

type Compiled<C> = (C, u8, usize, usize, usize, usize, usize);
type IncCompiledOutput<T> = Compiled<Vec<T>>;
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
mod image;
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
type NativeImage = Compiled<Arc<image::Executable>>;
#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
)))]
type NativeImage = ();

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
        self.compile_arm64_entry(module, "main")
    }

    fn compile_arm64_entry(
        &mut self,
        module: &Module,
        entry: &str,
    ) -> Result<Option<IncCompiledOutput<u32>>, String> {
        self.linked = None;
        let Some(Refreshed {
            fn_names,
            entry_tag,
            cache_hits,
            recompiled,
            parallel_threads,
        }) = refresh(
            &mut self.arm64_cache,
            module,
            entry,
            |m, lowering, f, key| {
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
            },
        )?
        else {
            return Ok(None);
        };

        // Assemble final machine-code buffer via O(N) memcpy + O(K) BL relocation patching!
        let (units, calls) = fn_names.iter().fold((4, 1), |(units, calls), name| {
            let f = &self.arm64_cache[name];
            (units + f.code.len(), calls + f.call_patches.len())
        });
        // Include room for cold fault stubs so a single checked operation
        // does not double the entire linked image.
        let faults = super::integer::Fault::ALL.len().min(calls - 1);
        let mut words = Vec::with_capacity(units + 9 * faults);
        let mut fn_offsets: HashMap<&str, usize> = HashMap::with_capacity(fn_names.len() + faults);
        let mut all_patches: Vec<(usize, &str)> = Vec::with_capacity(calls);
        let mut loops_unrolled = 0usize;

        // C-ABI entry stub: STP X29, X30, [SP, #-16]!; BL entry; LDP X29, X30, [SP], #16; RET
        words.push(0xa9bf_7bfd);
        all_patches.push((words.len(), entry));
        words.push(0x9400_0000);
        words.push(0xa8c1_7bfd);
        words.push(0xd65f_03c0);

        for name in &fn_names {
            let cached = &self.arm64_cache[name];
            let base = words.len();
            fn_offsets.insert(name.as_str(), base);
            words.extend_from_slice(&cached.code);
            for (rel, callee) in &cached.call_patches {
                all_patches.push((base + *rel, callee.as_str()));
            }
            loops_unrolled += cached.loops_unrolled;
        }

        // Patch all inter-function BL relocations!
        for fault in super::integer::Fault::ALL {
            if all_patches.iter().any(|(_, name)| *name == fault.label()) {
                fn_offsets.insert(fault.label(), words.len());
                super::codegen_ssa_arm64::jit_fault_stub(&mut words, fault);
            }
        }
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
            entry_tag,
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
        self.compile_x86_64_entry(module, "main")
    }

    fn compile_x86_64_entry(
        &mut self,
        module: &Module,
        entry: &str,
    ) -> Result<Option<IncCompiledOutput<u8>>, String> {
        self.linked = None;
        let Some(Refreshed {
            fn_names,
            entry_tag,
            cache_hits,
            recompiled,
            parallel_threads,
        }) = refresh(&mut self.x86_cache, module, entry, |m, lowering, f, key| {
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

        let (units, calls) = fn_names.iter().fold((14, 1), |(units, calls), name| {
            let f = &self.x86_cache[name];
            (units + f.code.len(), calls + f.call_patches.len())
        });
        // Include room for cold fault stubs so a single checked operation
        // does not double the entire linked image.
        let faults = super::integer::Fault::ALL.len().min(calls - 1);
        let mut bytes = Vec::with_capacity(units + 26 * faults);
        let mut fn_offsets: HashMap<&str, usize> = HashMap::with_capacity(fn_names.len() + faults);
        let mut all_patches: Vec<(usize, &str)> = Vec::with_capacity(calls);
        let mut loops_unrolled = 0usize;

        // C-ABI entry stub: SUB RSP, 8; CALL entry; ADD RSP, 8; RET
        bytes.extend_from_slice(&[0x48, 0x83, 0xec, 0x08, 0xe8]);
        all_patches.push((bytes.len(), entry));
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        bytes.extend_from_slice(&[0x48, 0x83, 0xc4, 0x08, 0xc3]);

        for name in &fn_names {
            let cached = &self.x86_cache[name];
            let base = bytes.len();
            fn_offsets.insert(name.as_str(), base);
            bytes.extend_from_slice(&cached.code);
            for (rel, callee) in &cached.call_patches {
                all_patches.push((base + *rel, callee.as_str()));
            }
            loops_unrolled += cached.loops_unrolled;
        }

        for fault in super::integer::Fault::ALL {
            if all_patches.iter().any(|(_, name)| *name == fault.label()) {
                fn_offsets.insert(fault.label(), bytes.len());
                super::codegen_ssa_x86_64::jit_fault_stub(&mut bytes, fault);
            }
        }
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
            entry_tag,
            fn_names.len(),
            cache_hits,
            recompiled,
            parallel_threads,
            loops_unrolled,
        )))
    }

    /// Incrementally compile & execute a module natively in-process (`MAP_JIT` on Apple Silicon,
    /// `RW then RX` on Linux x86_64), seamlessly falling back to the full JIT compiler for
    /// non-SSA-direct modules (GPU, HttpRouter, GGUF, etc.)!
    pub fn run_incremental(&mut self, module: &Module) -> Result<IncrementalRunResult, JitError> {
        self.run_incremental_entry(module, "main")
    }

    pub(crate) fn run_incremental_entry(
        &mut self,
        module: &Module,
        entry: &str,
    ) -> Result<IncrementalRunResult, JitError> {
        self.run_impl(ModuleInput::Borrowed(module), entry)
    }

    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    fn prepare_native(
        &mut self,
        input: &mut ModuleInput<'_>,
        entry: &str,
    ) -> Result<Option<NativeImage>, String> {
        // An inline source always runs its `main`, so its image does not name the entry.
        if let (ModuleInput::Inline { source: owner, .. }, Some((previous, image))) =
            (&*input, &self.linked)
            && previous.ptr_eq(&Arc::downgrade(owner))
        {
            self.cumulative_cache_hits += image.2;
            return Ok(Some(image.clone()));
        }
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        let built = self.compile_arm64_entry(input.module()?, entry)?;
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        let built = self.compile_x86_64_entry(input.module()?, entry)?;
        let Some((code, tag, n, hits, dirty, threads, loops)) = built else {
            return Ok(None);
        };
        let code = Arc::new(image::Executable::new(&code)?);
        if let ModuleInput::Inline { source: owner, .. } = input {
            let warm = (code.clone(), tag, n, n, 0, 1, loops);
            self.linked = Some((Arc::downgrade(owner), warm));
        }
        Ok(Some((code, tag, n, hits, dirty, threads, loops)))
    }

    pub(super) fn run_impl(
        &mut self,
        mut input: ModuleInput<'_>,
        entry: &str,
    ) -> Result<IncrementalRunResult, JitError> {
        self.total_runs += 1;
        let t_total = Instant::now();

        #[cfg(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "linux", target_arch = "x86_64")
        ))]
        {
            let t_comp = Instant::now();
            if let Some((
                image,
                entry_tag,
                total_fns,
                cache_hits,
                recompiled_fns,
                parallel_threads,
                loops_unrolled,
            )) = self.prepare_native(&mut input, entry)?
            {
                let compile_us = t_comp.elapsed().as_micros();
                let t_exec = Instant::now();
                // The exclusive engine borrow keeps the pinned strings alive.
                let raw_ret = unsafe { crate::backend::jit_rt::run_code(image.entry()) }?;
                let exec_ns = t_exec.elapsed().as_nanos();
                let value = match entry_tag {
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
                    code_units: image.units,
                    compile_us,
                    exec_ns,
                    total_us: t_total.elapsed().as_micros(),
                });
            }
        }

        // Seamless fallback to full JIT compiler (supports Metal 3 GPU, pthreads, GGUF, HttpRouter!)
        let module = input.module()?;
        let res = crate::backend::codegen_x86_64::jit_run_native_entry(module, entry)?;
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

#[cfg(all(
    test,
    any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    )
))]
mod mapping_tests {
    use super::{Arc, JitValue, Weak, image::Executable};
    use crate::backend::daemon::AxiomDaemonEngine;
    use crate::backend::jit_rt::VirtualHalGuard;
    use crate::parser::parse_module;

    const SOURCE: &str = r#"module strings
        fn number() -> u64 { "41".parse_u64().unwrap_or(0) }
        fn main() -> u64 { number() + 1 }"#;

    fn mapping(daemon: &AxiomDaemonEngine) -> Weak<Executable> {
        let (_, image) = daemon.jit.linked.as_ref().expect("linked native image");
        Arc::downgrade(&image.0)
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
        assert!(old.upgrade().is_none());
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
        assert!(daemon.jit.linked.is_none());
        assert!(first.upgrade().is_none());

        assert_eq!(daemon.run_source(SOURCE).unwrap().value, JitValue::U64(42));
        let second = mapping(&daemon);
        daemon
            .jit
            .compile_x86_64_incremental(&other)
            .unwrap()
            .unwrap();
        assert!(daemon.jit.linked.is_none());
        assert!(second.upgrade().is_none());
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
