# Axiom (`.ax`)

[![CI](https://github.com/z23cc/axiom/actions/workflows/ci.yml/badge.svg)](https://github.com/z23cc/axiom/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

> **Human writes the Axioms (Intent, Boundaries, Policies). AI writes the Implementation. The Compiler Proves, Repairs, Splits & Accelerates the Rest.**

**Axiom** is an **AI-native, proof-carrying, Systems-Velocity SSA-Direct ARM64/x86_64 Machine Codegen (Explicit Wrapping Arithmetic `+%`/`-%`/`*%` + LLVM Range Overflow Elision, Inline `AxVec` Memory Layout on LLVM & SSA-Direct + Pruned SSA Alpha-Renaming, Branchless If-Conversion `Select` → ARM64 `CSEL`/x86_64 `CMOV`, Hardware IEEE 802.3 `CRC32B` Loop-Idiom Recognition [`0.94 ms` vs `clang -O3` `1.77 ms` = `1.88×` faster!], Bounds-Hoisted Direct NEON/SSE2 `Vec` SIMD Loops, Cache-Line-Packed 16-Byte Flat `AxMap`, Single-Pass RFC-8259 `Json.parse` Document Parser + Zero-Malloc Fast Scanner, Poletto–Sarkar Register Spilling & IEEE-754 `f64` Codegen, Zero-Miscompilation 4-Way Differential Compiler Fuzzer `axiom diff-fuzz`, `pub`/`priv` Module Encapsulation + Zero-Cost Capturing Closures + Multi-Package `axiom.toml` `[dependencies]`, `kqueue`/`epoll` Non-Blocking Async HTTP Event-Loop Reactor `serve_async`, `AXDBG01` Source-Line Debug Maps, Function-Level CSG Incremental Multi-Core JIT `155 µs` + Resident `axiomd`, Compiler-Emitted Executable `AutoPatch`es, Spec-First `axiom repo-map`, Z3-Verified `axiom superopt`, Real OS Pthread Concurrent Ownership, Native Q4_0 GGUF KV + BPE `Tokenizer`, and Self-Certifying Fixed-Point Self-Hosting) programming language** (v3.2.0 "Systems-Velocity Singularity") designed for **1,000× faster compilation, 1,000× faster execution, and 1,000× higher AI-agent productivity**. Built with Rust, ed25519-dalek for signed certificates, Serde for certificate JSON and a concurrent Z3 daemon pool with disk theorem cache, **reaching `~1.19×` geomean of `clang -O3` across 9 general-purpose systems microbenchmarks (Hashing, Bitwise & Table CRC32, HeapSort, HashMap, JSON, Binary Search, Vec SIMD) in BOTH LLVM AOT and Zero-LLVM `--jit` while compiling `62×–88×` faster than `clang -O3` / `rustc -O`**, and verified by a **self-certifying 3-target fixed-point self-hosted compiler** (`SHA-256(stage2.ll) == SHA-256(stage3.ll)`).

See [docs/DESIGN.md](docs/DESIGN.md) for the complete architecture manifesto.

---

## Verification policy

After Tier 0 static checks pass, Tier 1 reports a status for each function. The strictest status in the module determines whether a command can proceed.

| Tier 1 status | Meaning | `check` and `check --incremental` exit code | Interpreter (`run`) | `run --jit` and `build` |
| --- | --- | --- | --- | --- |
| `PROVEN` | Z3 proved every generated obligation, with at least one checked. | 0 | Allowed | Allowed |
| `UNCHECKED` | No local proof obligations were checked. | 0 | Allowed | Allowed |
| `FALLBACK_SIM` | Verification was inconclusive, for example due to an unsupported expression or a solver timeout. | 2 | Checks contracts on executed paths | Blocked |
| `PROOF_FAILED` | An obligation has a counterexample, or the input constraints are inconsistent. | 2 | Blocked | Blocked |

Tier 1 checks the function's input constraints separately from its body. An impossible combination of parameter ranges, refinements and `requires` produces `UNSATISFIABLE_PRECONDITION` in the verification note. An inconclusive entry check reports `PRECONDITION_UNKNOWN` and falls back to simulation. A satisfiable entry alone contributes zero proven obligations.

Proofs cover the generated obligations under the function's assumptions. For example, a function with only a `requires` clause can be `UNCHECKED` because it assumes the precondition. When Z3 verifies a caller, it checks the callee's precondition at each modeled call. An `UNCHECKED` caller may pass `check` with an invalid argument. For direct calls from such functions, the CLI (`run --jit`, `build`, `ship`) adds a runtime assertion at the callee's entry. A violation stops native execution with exit code 102 or traps in WebAssembly. The interpreter reports a contract violation. A successful check gives no proof of unspecified behavior or of the generated machine code.

To inspect proof coverage, run `axiom check main.ax --json` and read each entry in `tier1_verifications`. A module with status `OK` can contain `UNCHECKED` functions with zero obligations. The incremental JSON summary counts only `PROVEN` functions under `proven` and counts both blocking statuses under `failed`. Shipping also requires resolved verification obligations.

`run --db` requires the interpreter and reports database initialization and write errors before printing a successful result.

### Container contracts, captures and independent checks

[Runnable example](examples/proof_views.ax) · [Offline evidence and trust boundaries](docs/certificates.md#per-function-alethe-evidence)

```sh
axiom check examples/proof_views.ax --json
axiom captures examples/proof_views.ax --json
axiom prove examples/proof_views.ax --fn public_value --noninterference --json
```

- In specifications, use `v.view().len()`, `v.view().get(i)` and `m.view().has(k)` on named read-only inputs, locals and results. The supported containers are `Vec` of u64, `Vec<u8>` and maps with u64 keys and u64 or i64 values. Use a u64 variable or literal for the index. A vector read adds a bounds obligation. A map read follows the existing missing-key semantics. Guards and interpreter contracts lower views to ordinary reads without materializing snapshots. Executable code cannot store a view.
- Tier 1 can expand a vector sum with a known length through 16 elements, including a direct equality in `requires`. The verifier follows exact lengths through `push` and `pop` and applies the limit to the length at the sum. It tries an inductive element relationship for a zero-based identity fill followed by an indexed read. Z3 must prove the base and step before the relationship can be used.
- `captures` summarizes declared effects, possible callback invocations in tasks or arenas, named callback effects and parameter memory that may be returned, shared or stored. Check `limitations` for unresolved generic code and merged origin bits. These are conservative summaries. An empty list does not establish purity.
- `prove --noninterference` compares two runs with the same public inputs and independent `Secret` arguments. It checks the actual implementations, including explicit declassification, without assuming their postconditions. It requires an unrestricted, loop-free scalar function with no effects, calls or failure clauses. Only public return values and arithmetic safety are checked. Timing, resource use, I/O and concurrent observations remain outside this check.

### Inspect contract strength

```sh
axiom check main.ax --strength --json
axiom infer-specs main.ax --strength --json
axiom audit-diff before.ax after.ax --strength --json
```

A proven postcondition can leave the result unconstrained. For example, `r >= 0` holds for every `u64`. The optional `contract_strength` report replaces the return value with an independent input of the declared type and checks all postconditions together under the original preconditions. During inference, individual scalar clauses proved true for an arbitrary result are discarded even without the flag.

The report tests one change at a time, including a tenfold change in a positive constant divisor and replacing the body with zero, false or a matching input. For example, under `1 <= x <= 10`, both `x + 1` and `x - 1` meet `r <= 11`. A survivor needs both a Z3 witness of different behavior on a permitted input and a fresh proof of the changed body. The report distinguishes equivalent changes, rejections by postconditions, arithmetic faults and inconclusive results. A surviving change or an unrestricted result triggers `WEAK_OR_VACUOUS_ENSURES`.

- `check` and `infer-specs` report warnings. The original Tier 1 results and code generation policy stay intact. `audit-diff --strength` fails on warnings in the proposed module, including pre-existing ones.
- The analysis considers proven postconditions on read-only `u64`, `i64` and `bool` functions with simple contracts. Mutations cover scalar additions, subtractions, comparisons and boolean operators in supported straight-line and conditional code. The budget allows eight mutations per function and 64 probes per module including independent-result checks. See `truncated`, `vacuous` (null for unknown) and individual outcomes. Finding no survivor does not prove specification completeness.
- MCP accepts `check_strength: true` on `axiom_check`, `axiom_infer_specs` and `axiom_audit_diff`. Incremental cache statistics describe the original verification. Optional probes run separately.

### Observe an unfinished expression

```sh
axiom holes examples/ai_typed_holes.ax --fn checkout --inputs '[{"cart":{"subtotal":100,"discount":15}}]' --json
axiom holes main.ax --live --json
```

By default `holes` returns static information only. Supply named input objects or use `--live` to run the module's test blocks. MCP `axiom_holes` accepts `source` with optional `fn` and `inputs`, or `live: true`. Each sample stops at the first hole and returns its location, visible values, call stack and observed branch decisions. Join the hit with `typed_holes` by function and location. A sample can also finish without reaching a hole or report a fault. Ordinary execution still stops on unfinished code.

A batch accepts up to 16 samples. Each uses an independent deterministic world with a 10,000-step limit, 64 call frames and the last 64 branch decisions. Arguments support scalars and simple records. Probes reject unsupported operations such as methods, external calls, spawned tasks and arena blocks. Snapshots hide values outside the supported plain types.

### Integer behavior and proof scope

For `u64` and `i64`, binary `+`, `-` and `*` check overflow. Use `+%`, `-%` and `*%` to keep the low 64 bits. Division and remainder by zero fault. Signed division truncates toward zero, with `i64::MIN / -1` returning `i64::MIN` and remainder zero. Shifts use the low six bits of the shift count. Signed right shift extends the sign bit.

The native JIT returns an arithmetic error to its caller after joining child tasks. On that error the runtime restores nested arenas and releases live Vec, Map, StrBuf and Channel handles tracked for the invocation. Standalone native binaries exit with code 101 on an arithmetic fault. WebAssembly traps.

- `synth` requires a complete proof with at least one obligation per function, no remaining holes or static errors, and all tests passing for `fully_proven`.
- `diff-verify` compares the return value and first arithmetic fault for supported scalar functions. Unsupported constructs can yield `UNCHECKED`.
- `superopt` reports the fastest measured candidate separately from source equivalence. A winning time comes from three runs on one input. The Z3 checks in [the native rule tests](src/backend/integer/rules.rs) cover selected integer guards and reductions. They leave register allocation and the rest of the compiler outside the proof.

### Replaying a failure

Pass the complete `replay_seed` back to `axiom sim file.ax --seed <URI>` or `axiom cluster-sim file.ax --seed <URI>` with the same program. A native replay includes the generator prefix length and function name. A cluster replay includes the node count and drop and duplication percentages. Older cluster seeds require the original network settings. Shrinking keeps the observed failure and, for cluster schedules, checks that a send enabled each retained delivery.

Cluster simulation checks the sum of `node_metric` against the **upper bound** from `expected_cluster_sum` after each successful delivery, including duplicates. `CLUSTER_VERIFIED` covers the observed checks only. A run with no checks or a batch that hits the 80-step limit with pending messages reports `CLUSTER_INCONCLUSIVE` unless a fault was found. Both return exit code 0. Inspect the JSON status for coverage. A reported bug returns exit code 2.

The totals `invariant_checks`, `unchecked_seeds` and `step_limit_seeds` cover the batch. `last_run` describes the final or failing seed and includes the replay URI, stop reason, pending count and final sum when available. An all-dropped schedule may have a final sum without any delivery checks. For an example of convergence under reordered and repeated updates, run `axiom cluster-sim examples/distributed_max.ax --nodes 3 --drop-pct 0 --dup-pct 40 --seeds 1 --json`. Each version is at most 3. A final sum of 9 after the queue empties means all three replicas reached 3.

## Entry points and backend tests

`axiom run main.ax --jit --fn other` calls `other()` directly. The default is `main()`. Both `--fn other` and `--fn=other` select a single zero-argument entry. The JIT accepts a single scalar result or `unit` and checks entry preconditions before execution. Missing functions, duplicate selectors and unsupported return types produce errors.

Run `cargo test --test backend_matrix` with Clang and Node.js installed. Each shared case has an expected value and separate tests for the interpreter, native JIT (macOS ARM64 or Linux x86_64), LLVM executable and WebAssembly in V8. For a compiler regression, add the smallest reproducing program and its expected result to [the matrix](tests/backend_matrix.rs). Use [entry tests](tests/jit_entry.rs) or [verification tests](tests/verification_policy.rs) for CLI diagnostics and rejection cases.

For a release-to-release comparison, see [compiler and runtime benchmarks](bench/performance/README.md). The script checks program outputs and records cold and warm JIT times, incremental workspace checks, native build times and peak resident memory in separate columns.

### Incremental compilation in the daemon

The daemon keeps the last successfully checked inline source and its report in memory. An identical request can reuse that report and, when available, the linked native code. Each run still executes the program and each test request runs the tests. The daemon drops the syntax tree after the request. When a test or a fresh compilation needs the tree again, the daemon parses the source on demand.

A source edit uses the per-function caches. A request with a path reloads the workspace and its imports. Inconclusive proofs are retried. The response field `compile_us` measures JIT compilation only. Measure a full request over the socket to include JSON decoding, checking and transport.

### SSA and allocation optimizations

The SSA optimizer reuses dominating values and recognizes small associative trees of wrapping and bitwise operations. It preserves checked arithmetic order, floating-point order and potentially faulting calls. The checked unsigned SIMD reduction accumulates four independent pairs of 32-bit limbs before widening the result. Tests check carry and fault equivalence with Z3 and compare the runtime kernel to scalar results across alignment offsets and tails.

Inside explicit arenas, eligible loops with local numeric vectors can reclaim scratch storage after each iteration. Aliases, early exits, external references or observed memory counters inhibit this optimization. Adjacent vector constructors followed by straight-line pushes can reserve for multiple destinations. The start may be a u64 literal or a read-only u64 parameter. The exclusive bound can also be an immutable `let end: u64` immediately before the constructors. For a positive constant stride the compiler counts trips before allocation. A runtime guard retains ordinary growth for tiny or oversized fills and possible induction overflow. Speculative capacity is bounded at 8 MiB across the destinations. Modules observing allocation counters skip this optimization. See the [comparison harness](bench/performance/README.md) to measure these workloads.

SSA bounds and capacity checks share a definition index for each optimization round. SIMD detection delays indexing stack slots until the loop shape matches. Native ARM64 and x86-64 reuse the SIMD candidates detected during function selection. The checked vector map handles eight u64 additions or subtractions per batch. It replays a failing batch in scalar order and preserves writes through the last successful element. Successful CLI execution can hand the checked module directly to the JIT. Full semantic graphs remain available for check reports, rejected programs and certificates.

### Custom GPU maps

For `Table.gpu_apply` and `Table.gpu_apply2`, the compiler selects one of three paths.

- **Direct** runs a single Metal pass for eligible operations such as wrapping arithmetic and bitwise selection.
- **Checked** finds the first faulting row on Metal before writing. A second pass computes and stores the rows preceding that row, or the whole column if every row passed. The CPU resumes at the faulting row to raise the usual error. This extra evaluation can increase the cost of a long loop.
- **CPU only** runs the compiled row function when Metal cannot preserve its semantics, including `f64` computations. For integer columns, a `bool` parameter reads the low bit and an `f64` parameter receives a numeric conversion. Floating-point results written to integer columns truncate toward zero and saturate at the integer limits.

Metal is attempted from 65,536 rows. Set `AXIOM_GPU_DEVICE=measured` to raise the threshold to 262,144 for loop-free kernels with at most two arithmetic operators. Use `cpu` to force CPU execution or `metal` to request Metal even for small tables. Unsupported kernels still use the CPU. `AXIOM_GPU_THREADS` accepts 64, 128 or 256 (default), capped by device limits. If a submitted in-place Metal command fails, execution stops to avoid applying a map twice.

Set `AXIOM_GPU_TRACE=1` to see the actual device, reason, threshold, row count, pipeline cache status and threadgroup size on stderr. On replay, `cpu_from` gives the first row left for the CPU. The device is `mixed` if Metal committed a prefix or `cpu` when row zero faulted. On macOS, `init_ns` records Metal initialization and waiting, `pipeline_ns` covers pipeline lookup or creation, and `dispatch_ns` covers submission through completion. These timings exclude CPU fallback execution. See the [device comparison](bench/performance/README.md) for whole-call measurements.

## Ownership and native execution

A concrete struct can implement `Drop`, and structs containing owned or `Drop` fields receive synthesized recursive drop glue (`__ax_drop_glue_<Struct>`). The compiler tracks 3-state ownership (`Owned`/`Borrowed`/`Mixed`), checks destructor signatures and effects, evaluates return values, and inserts cleanup in reverse order for owned locals, `take` parameters, and conditionally-moved owners via per-owner drop flags (`__ax_live_*`). Moving a value with `take` transfers cleanup to the receiver. When a function returns one of two owners through a tail `if` or `match`, each branch releases the unused owner.

```axiom
module resources
import std_ffi;

struct Guard { id: u64 }
impl Drop for Guard {
    fn drop(self) uses { Console } { Console.print("released", self.id); }
}
fn consume(take b: OwnedBuffer) -> u64 uses { Ffi } { b.size }
fn main() -> u64 uses { Console, Ffi } {
    let g = Guard { id: 20 };
    let b = alloc_buffer(41);
    consume(take b)
}
```

`std_ffi` wraps `malloc` and `free` in `OwnedBuffer`. Its `Ptr` is opaque. Foreign code must honor the declared C ABI and pointer lifetime. Use the interpreter or LLVM native builds for this example. Direct JIT does not resolve these extern declarations.

LLVM, ARM64 and x86_64 consume verified `SsaFn` graphs for eligible functions. Scalar replacement covers read-only arguments and local structs with one to four scalar fields, variants with zero or one `u64` payload, and unguarded matches. Runtime calls include operations on `Map<u64,u64>` and `Time`. The AST emitters still handle unsupported functions, including nested aggregates, multi-register aggregate returns and guarded matches.

## Core Capabilities

- **Systems-Velocity v3.2.0: Inline `AxVec`, Branchless `CSEL`/`CMOV`, Hardware `CRC32B`, Wrapping Math, Packed `AxMap` & RFC-8259 `Json.parse` (`src/opt/ssa.rs`, `codegen_llvm.rs`, `codegen_ssa_arm64.rs`, `codegen_ssa_x86_64.rs`, `runtime/axiom_silicon.m`, `axiom_portable.c`)**:
  - **Explicit 64-Bit Wrapping Arithmetic (`+%`, `-%`, `*%`) & Sound LLVM Range Overflow Elision**: Guarantees deterministic modulo-$2^{64}$ wraparound across Interpreter, `--jit`, `--fast`, and LLVM AOT (enabling `SplitMix64` / PRNG / crypto kernels on LLVM AOT at `0.98×` of `clang -O3`), while sound range-guard analysis eliminates spurious overflow traps inside `while lo < hi` / `while i < n` / `while end > 0` loops so LLVM emits branchless `CSEL` + SIMD.
  - **Inline `AxVec` Memory Layout (`data*`, `len`, `cap`) Across LLVM & SSA-Direct + Pruned SSA Alpha-Renaming**: Inlines `Vec.get`/`set`/`len`/`push` directly to `LDR/STR [data, idx, LSL #3]` (with out-of-line cold OOB traps in SSA-Direct), adds Pruned SSA liveness + lexical alpha-renaming so multi-loop algorithms like HeapSort stay 100% in SSA-Direct, and hoists bounds checks to a single pre-loop check for direct 32-byte/iter NEON/SSE2 `Vec` SIMD loops (**`14.69 ms → 1.27 ms` = `11.6×` speedup**!).
  - **Branchless If-Conversion (`SsaOp::Select` → ARM64 `CSEL` / x86_64 `CMOV`) & Hardware `CRC32B` Loop-Idiom Recognition**: Flattens pure diamond & triangle `if` CFGs into branchless `CSEL`/`CMOV` (**`BSEARCH` `--jit` `139.83 ms → 39.01 ms`, LLVM `70.90 ms → 24.78 ms`**) and lowers proven-32-bit IEEE 802.3 (`0xEDB88320`) bitwise CRC32 loops to single-cycle ARMv8 **`CRC32B`** (**`23.60 ms → 0.94 ms` = `25.1×` speedup, `1.88×` faster than `clang -O3` & `1.90×` faster than `rustc -O`!**) / branchless x86_64 `CMOVC`.
  - **Cache-Line-Packed 16-Byte Flat `AxMap` & Single-Pass RFC-8259 `Json.parse` (`JsonDoc`)**: Packs `{ key, val }` into a single 16-byte/slot Fibonacci-hashed flat array (supporting all $2^{64}$ keys including `0` & `u64::MAX`), upgrades `Json.get_u64`/`get_str` with SIMD `strstr` + zero-`malloc` thread-local string slab (**`1.53×` faster than naive Rust**), and adds full validating `Json.parse` (`is_valid`, `len`, `has`, `get_u64`, `get_str`, `get_bool`, MVS auto-drop).
  - **General Systems Microbenchmarks on Apple M5 Max (5-Run Medians, All 9 Checksums Bit-Exact Match; Compile: `--jit` `2.52 ms` vs C `155.8 ms` [`62×`] vs Rust `221.0 ms` [`88×`])**:
    - `SplitMix64` 10M: C `31.37 ms` | Rust `30.10 ms` | **Axiom `--jit` `32.13 ms`** | **Axiom LLVM `30.62 ms` (`0.98×`)**
    - `FNV-1a 32` 10M: C `16.56 ms` | Rust `16.52 ms` | **Axiom `--jit` `18.50 ms`** | **Axiom LLVM `16.54 ms` (`1.00×`)**
    - `CRC32 Bitwise` 1M B: C `1.77 ms` | Rust `1.79 ms` | **Axiom `--jit` `0.94 ms` (`0.53×`, `1.88×` faster than C!)** | **Axiom LLVM `1.72 ms` (`0.97×`)**
    - `CRC32 Table` 5M B: C `8.74 ms` | Rust `8.69 ms` | **Axiom `--jit` `8.27 ms` (`0.95×`)** | **Axiom LLVM `8.51 ms` (`0.97×`)**
    - `HeapSort` 100K: C `3.76 ms` | Rust `4.46 ms` | **Axiom `--jit` `6.68 ms`** | **Axiom LLVM `4.41 ms` (beats Rust!)**
    - `HashMap` 100K ins+get: C `2.73 ms` | Rust `2.28 ms` | **Axiom `--jit` `3.56 ms`** | **Axiom LLVM `2.88 ms` (`1.06×`)**
    - `JSON` 100K×3 fields: C `2.45 ms` | Rust `6.99 ms` | **Axiom `--jit` `4.57 ms`** | **Axiom LLVM `4.63 ms` (`1.5×` faster than Rust)**
    - `Binary Search` 1M queries: C `21.24 ms` | Rust `24.32 ms` | **Axiom `--jit` `39.01 ms`** | **Axiom LLVM `24.78 ms` (`1.17×`)**
    - `Vec Sum Loop` 10M: C `1.02 ms` | Rust `1.04 ms` | **Axiom `--jit` `1.27 ms` (`11.6×` speedup!)** / `v.sum()` **`0.47 ms` (`2.2×` faster than C!)**
- **Full SSA-Direct Register-Spilling & IEEE-754 `f64` Codegen (ARM64 + x86_64) & Zero-Miscompilation Differential Fuzzer (`src/backend/codegen_ssa_arm64.rs`, `codegen_ssa_x86_64.rs`, `src/ai/diff_fuzz.rs`, `axiom diff-fuzz`)**:
  - **Poletto–Sarkar Linear-Scan Register Spilling (ZERO AST Fallback on 30+/50+ Live Vars!)**: Allocates 16 GPRs + 16 FPRs on ARM64 (`X9..X14, X19..X28` + `D8..D23`) and 9 GPRs + 8 SSE2 FPRs on x86_64 (`R8..R11, RBX, R12..R15` + `XMM8..XMM15`), evicting longest-lived intervals to Call-safe `[X29, #slot*8]` / `[RBP + disp32]` stack spill slots with cycle-safe Phi moves across mixed GPR/FPR/Spill locations and `IfExpr` desugaring.
  - **Native IEEE-754 `f64` Hardware FP Codegen & 4× Loop Unrolling**: Direct `FADD`/`FSUB`/`FMUL`/`FDIV`/`FNEG`/`FCMP` (ARM64) and `ADDSD`/`SUBSD`/`MULSD`/`DIVSD`/`XORPD`/`UCOMISD` (x86_64) inside 4× unrolled loops — running **10M-iter `f64` recurrence in `12.74 ms` vs `clang -O3` `14.46 ms` (`1.14×` faster runtime, `0.416 ms` vs `111.76 ms` compile = `268×` faster compile!)**.
  - **Differential compiler tests** (`axiom diff-fuzz --seeds 500 --json` or MCP `axiom_diff_fuzz`) generate 12 program families, including short-circuit side effects, tuple and string matching, and capturing closures. Every 32 cases cover all families. Each program passes Tier 0 before the test compares result types and bits across the interpreter, optimized AST and host JIT. Both native targets must emit code. Only the host target executes. Each failure includes the generated `source`, `case_index` and a `replay` command for the same compiler version.
- **Production Language, Async I/O Reactor & Debug Map Foundation (`src/frontend/namespaces.rs`, `workspace.rs`, `src/opt/mono.rs`, `src/ai/debug_map.rs`, `runtime/axiom_silicon.m`, `axiom_portable.c`)**:
  - **`pub`/`priv` Module Encapsulation & Multi-Package `axiom.toml` `[dependencies]`**: Supports explicit `pub` exports & `priv` helpers across external path-dependency packages (`dep = { path = "../dep_pkg" }`), rejecting cross-module private access with Tier 0 `PRIVATE_SYMBOL_ACCESS` + executable `AutoPatch`.
  - **First-Class Zero-Cost Capturing Closures (`let f = |x| x * scale + bias; let g = |a, b| f(a) + b;`)**: Defunctionalizes single-param, multi-param, `f64`-capturing, and nested transitive closures into zero-overhead monomorphized static functions (auto-inlined by SSA across LLVM, ARM64 JIT, and x86_64 JIT).
  - **Non-Blocking `kqueue` (macOS) / `epoll` (Linux) Async HTTP Event-Loop Reactor (`router.serve_async(port)`)**: Single-thread kernel-multiplexed non-blocking socket reactor supporting static routes & dynamic Axiom `route_fn` callbacks (**200 live TCP HTTP/1.1 requests in `21.85 ms` = `9,155 req/s`** inside Zero-LLVM `--jit`!).
  - **Production `Str`/`Time` Stdlib & `AXDBG01` Source-Line Debug Maps (`--debug` / `axiom inspect-debug`)**: Adds `Str.slice`, `Str.trim`, `Str.starts_with`, `Str.ends_with`, `Str.replace`, `Time.now_ms`, `Time.now_ns` across all 4 backends, plus compact `AXDBG01` PC-to-source debug maps embedded in Mach-O / ELF64 binaries (`axiom inspect-debug <bin> --pc 0x...`).
- **SSA-Direct 3-Operand Register-Allocated ARM64 & x86_64 Codegen + Cross-Fn Inlining + Phi-Latch Coalescing + 4× Loop Unrolling (`src/backend/codegen_ssa_arm64.rs`, `codegen_ssa_x86_64.rs`, `src/opt/ssa.rs`)**:
  - **Zero-Stack-Traffic Direct SSA Emission**: Bypasses AST stack pushing entirely for verified pure scalar SSA functions — allocating directly into 16 ARM64 registers (`X9..X14, X19..X28`) / 9 x86_64 registers (`R8..R11, RBX, R12..R15`) with 3-operand ALU instructions (`ADD`/`SUB`/`MUL`/`EOR`/`LSL`/`LSR` & x86 `LEA`), immediate folding, power-of-2 strength reduction, and compare-branch fusion.
  - **SSA Cross-Function Inlining + Phi-Latch Coalescing + 4× Hardware Loop Unrolling**: Automatically inlines pure leaf helpers BEFORE SSA optimization (`SCCP`/`GVN`/`LICM`/`DCE`), coalesces loop-header `Phi` registers with their latch updates (eliminating 100% of back-edge `MOV`s!), and emits 4× unrolled hardware loop bodies with exact prologue/epilogue parity — running **10M-iter inlined `ssa_hot` in `11.04 ms` vs `clang -O3` `22.29 ms` (`2.02×` faster runtime!) with `0.300 ms` compile time (`342×` faster compile than `clang -O3`!)**.
- **Function-Level Content-Addressed CSG Incremental Multi-Core JIT & Zero-Cold-Start Resident `axiomd` Daemon (`src/backend/inc_jit.rs`, `axiom daemon`)**:
  - **Sub-Millisecond Incremental Recompilation (`155 µs` on 201-fn repos!)**: Span- and comment-independent SHA-256 AST semantic hashing caches every function's compiled ARM64/x86_64 machine code; editing 1 function out of 201 achieves **200/201 cache hits** and re-links in **`155 µs`** (`0.155 ms`, `~663×` faster than `clang -O3`!).
  - **Multi-Core Parallel Cold Compilation (`std::thread::scope`) & Unix-Socket `axiomd`**: Compiles dirty batches (`>= 8` fns) in parallel across up to 16 CPU cores (**201 functions in `2.373 ms` = `11.8 µs/fn`**!), and stays warm across tool calls via `axiom daemon --socket /tmp/axiomd.sock`.
- **AI v3.0 Super-Intelligence: Compiler-Emitted `AutoPatch`, Spec-First `axiom repo-map` & Z3-Verified `axiom superopt` (`src/ai/superopt.rs`, `src/verify/check.rs`, `src/ai/acp.rs`)**:
  - **1-Round Deterministic Repair via Compiler-Emitted `AutoPatch` (MCP `axiom_apply_patches`)**: Tier 0 diagnostics (`CONCURRENT_SEND_REQUIRES_TAKE`, `IMMUTABLE_MUTATION`, `MVS_IMMUTABLE_WRITE`, `MVS_BORROW_ESCAPE_RETURN`, `MVS_MISSING_MUT`, `AFFINE_MISSING_TAKE`, `UNDECLARED_EFFECT`, `TRAIT_BOUND_NOT_SATISFIED`) directly embed machine-executable `AutoPatch` payloads in `axiom check --json` and MCP `axiom_check`, repairing multi-bug ownership code to 0 errors in **1 single round**.
  - **Spec-First Whole-Repo Semantic Index (`axiom repo-map <dir>` / MCP `axiom_repo_map`)**: Scans entire `.ax` repositories and strips 100% of function bodies, emitting only modules, structs, enums, traits, tables, effects, contracts, and CSG hashes (**35 example modules / 132 functions compressed from `~15,963 → ~3,366` tokens = `78.9%` immediate token reduction**!).
  - **Z3-Verified Auto-Superoptimizer & Live JIT Microbenchmark Tournament (`axiom superopt <file.ax>` / MCP `axiom_superopt`)**: Automatically generates E-Graph + Z3 Closed-Form $O(1)$ + SSA-Direct 4×-Unrolled Native JIT candidates, proves mathematical equivalence ($\forall x.\; f_{\text{orig}}(x) \equiv f_{\text{opt}}(x)$) via Z3, and races them live on bare metal (**`2,105.7×` speedup `86.3 µs → 41 ns` on `tri_sum` (`✓ Z3 ∀x EQUIVALENT`)** and **`1,013.1×` speedup on `apex_compute`**!).
- **True Middle-End SSA IR (A-IR) & Unified Multi-Backend Optimization Pipeline (`src/opt/ssa.rs`, `--emit-ssa`, `axiom explain`)**:
  - **Full Textbook SSA Construction & Verification**: Builds explicit CFG `BasicBlock`s, computes Cooper–Harvey–Kennedy Dominator Trees (`idom`) & Dominance Frontiers (`DF`), runs Cytron et al. Minimal SSA `mem2reg` (`Phi` insertion & dominator-tree renaming), and formally verifies single-assignment & strict dominance (`verify_ssa`) before parallel-copy-safe structured De-SSA writeback feeding **LLVM, Apple Silicon ARM64 `MAP_JIT`, AND Linux x86_64 `mmap` JIT uniformly**.
  - **6 Unified Middle-End SSA Passes**: **SCCP** (Wegman–Zadeck Sparse Conditional Constant Propagation + dead-branch & unreachable-block pruning), **Dominator-Scoped Commutative GVN** (cross-block CSE where `a * 37 + b == b + a * 37` + algebraic identities), **Natural-Loop LICM** (dominator back-edge detection hoisting loop-invariant expressions to preheaders), **SSA Induction-Variable Bounds-Check Elimination** (proving `0 <= iv < v.len()` even on `while` loops!), **Copy Propagation**, and **Reverse Mark-Sweep SSA DCE**. Inspect live SSA IR with `axiom build <file.ax> --emit-ssa` or `axiom explain`.
- **Real OS Multi-Threaded Concurrent Ownership (`spawn` + `take`) & Generic `Channel<T>` / `Map<K, V>` (`src/opt/concurrent.rs`, `src/opt/drop_pass.rs`, `src/verify/check.rs`)**:
  - **Compile-Time Race-Free, Zero-Copy Concurrent Ownership (ZERO `Arc<Mutex<T>>`, ZERO `'a` Lifetimes, ZERO GC)**: Sending owned heap handles (`Vec`, `Tensor`, `Map`, `KvCache`, `Gguf`, `Tokenizer`) over `Channel<T>` statically requires `ch.send(take v)` (`CONCURRENT_SEND_REQUIRES_TAKE`), disarming `v` in the sender (`AFFINE_USE_AFTER_MOVE`) and auto-dropping `v` in the receiver. Borrowing parent-owned handles inside `spawn { ... }` without `take` is statically rejected (`CONCURRENT_SHARED_OWNED_HANDLE`), while `take v` into `spawn` transfers ownership with zero copies and zero double-frees.
  - **Real OS Pthreads Across BOTH LLVM Native AND Zero-LLVM JIT (`ARM64 MAP_JIT` + `x86_64 mmap`)**: `concurrent.rs` outlines `spawn { ... }` into top-level pthread workers via `Task.spawn` + `Task.join_all()`, atomically refcounts shared `AxChannel`s (`__retain`/`__drop`), packs `Channel<MyStruct>` into zero-interleaving atomic packets, and inherits atomic `AxMemScope` across threads (**1,000 cross-thread moved `Vec`+`Tensor` handles in `512.4 µs` inside Zero-LLVM ARM64 `MAP_JIT`, `Mem.live_allocs()` delta == `0`**!).
  - **Generic `Map<K, V>`**: First-class typed `Map<u64, f64>`, `Map<u64, str>`, `Map<str, f64>`, `Map<str, str>`, `Map<u64, u64>` with `set`/`get`/`has`/`remove`/`len` & deterministic auto-drop across all 4 backends.
- **Trait-Bounded Generics (`fn<T: Trait>`) & Generic `impl<T>` Methods on `Option<T>` / `Result<T, E>` (`src/opt/mono.rs`, `src/opt/generic_types.rs`, `src/verify/check.rs`)**:
  - **Statically Checked Trait Bounds (`fn score<T: Area + Scale>(x: T, k: u64) -> u64`)**: Tier 0 verifies every method call inside a generic body against declared trait bounds (`TRAIT_BOUND_MISSING_METHOD`) and validates every monomorphized call site (`TRAIT_BOUND_NOT_SATISFIED`) with zero runtime vtables or heap boxing across Interpreter, LLVM, ARM64 JIT, and x86_64 JIT.
  - **Generic `impl<T>` Blocks & Generic Functions Over Generic ADTs**: Write `impl<T> Option<T> { fn is_some(self) -> bool ... fn unwrap_or(self, fallback: T) -> T ... }`, `impl<T, E> Result<T, E>`, `impl<T> Area for Box<T>`, and generic functions over parameterized ADTs (`fn unwrap_generic<T>(o: Option<T>, fallback: T) -> T`), automatically monomorphized at every concrete instantiation.
- **Zero-Copy Interprocedural MVS `take` Ownership Moves & Nested-Struct Cross-Function SoA `Vec<Struct>` (`src/opt/drop_pass.rs`, `src/opt/soa_vec.rs`, `src/verify/check.rs`)**:
  - **Interprocedural Move Semantics**: Pass heap handles (`Vec`, `Map`, `Tensor`, `KvCache`, `Gguf`, `Tokenizer`, `Vec<Struct>`) by read borrow (`v: Vec`), exclusive mutable borrow (`mut v: Vec`), or zero-copy ownership move (`take v: Vec`), and return owned handles across functions (`-> Vec`, `-> Tensor`). Tier 0 statically enforces `AFFINE_USE_AFTER_MOVE` (including method calls & indexing after `take`), `MVS_MOVE_FROM_BORROW`, and `MVS_BORROW_ESCAPE_RETURN`, while `drop_pass.rs` automatically disarms moved locals and drops owned parameters/returns (**10,000 cross-fn moved `Vec`+`Tensor` handles in `1.90 ms`, `Mem.live_allocs()` delta == `0`**!).
  - **Nested-Struct Cross-Function Data-Oriented SoA `Vec<Struct>` (`src/opt/soa_vec.rs`)**: Recursively flattens nested structs (`struct Vec2 { x: f64, y: f64 }; struct Particle { id: u64, pos: Vec2, mass: f64 }`) into contiguous per-leaf column vectors (`id`, `pos__x`, `pos__y`, `mass`), eliminates struct materialization in `for p in ps` (unlocking automatic ARM64 NEON / x86_64 SSE2 vectorization!), supports nested column projection (`ps[0].pos.y`), and passes/returns `Vec<Particle>` across functions via read-borrow, `mut`, `take`, and synthesized `__SoaVec_Particle` returns (**4,000 column Vecs across 1,000 cross-fn round-trips in `205.5 µs`, `0` leaks**!).
- **MVS Auto-Drop & TLS Allocator Telemetry (`src/opt/drop_pass.rs`, `runtime/axiom_core.c`)**:
  - **LIFO Auto-Drop**: Compile-time escape analysis inserts destructors for owned `Vec`, `Vec<f64>`, `Vec<str>`, `Map`, `StrMap`, `Channel`, `Tensor`, `KvCache`, `Gguf`, `HttpRouter`, and `Tokenizer` across scopes, loop iterations, and early returns — verified via zero-contention thread-local `Mem.live_allocs()` / `Mem.freed_allocs()` (**30,000 heap objects across 10,000 iterations in `4.368 ms`, `Mem.live_allocs()` delta == `0`** across BOTH LLVM Native AND Zero-LLVM `--jit`!).
  - **MVS-Safe GGUF Ownership & Thread-Safe Metal 3 Caching**: `Gguf` clones owned tensors on `add_tensor`/`add_q4_tensor`/`get_tensor` for 100% double-free safety, and Metal 3 PSO/Q4 caches are mutex-protected for race-free multi-threaded execution.
- **True Generic Data Types (`Pair<A,B>`, `Option<T>`, `Result<T,E>`), Data-Oriented SoA `Vec<Struct>` & Collision-Free `mod::sym` Namespaces (`src/opt/generic_types.rs`, `src/frontend/namespaces.rs`)**:
  - **Zero-Cost Monomorphized Generic Structs & Enums**: Define `struct Pair<A, B>`, `enum Option<T>`, `enum Result<T, E>` (including nested generics `Box<Option<u64>>`), with full Tier 0 exhaustive `match` checking (`MATCH_NON_EXHAUSTIVE`), Z3 formal verification, and zero-overhead monomorphization across Interpreter, LLVM, ARM64 JIT, and x86_64 JIT.
  - **Data-Oriented SoA `Vec<MyStruct>` Lowering**: `let mut pts: Vec<Point> = Vec<Point>.new();` lowers directly into cache-contiguous per-field column vectors (`__soa_pts_x`, `__soa_pts_y`) with zero per-element heap allocation, **column projection** (`pts[i].x` touches ONLY the `x` cache line!), bounds-elided `for p in pts`, and automatic MVS auto-drop!
  - **Hygienic Multi-File Module Namespaces (`mod::sym`)**: Separate `.ax` modules can define colliding structs, enums, and functions (`billing::Record` vs `analytics::Record`, `billing::compute` vs `analytics::compute`) with zero symbol clashes while staying 100% backward compatible with unqualified imports.
- **Dynamic Function-Callback POSIX `HttpRouter.route_fn` & Native Q4_0 GGUF KV + BPE `Tokenizer`**:
  - **Live Dynamic Axiom HTTP Handlers (`router.route_fn("GET", "/double/:n", handle_double)`)**: Tier 0 statically validates handler signatures (`fn(param: str, body: str) -> str`, rejecting mismatches via `ROUTE_FN_SIGNATURE_MISMATCH`), and ALL backends — Interpreter, LLVM (`@axiom_fn_*`), Apple Silicon `MAP_JIT` (`ADR X0` called directly from detached C worker pthreads!), and Linux x86_64 `mmap` JIT (`LEA RAX, [RIP + rel32]`) — execute live Axiom business logic per request (**`127 µs/req` = `7,870 req/s`** sequential TCP loopback in `--jit`!).
  - **Native 18-Byte `GGML_TYPE_Q4_0` GGUF v3 + KV Metadata + BPE `Tokenizer`**: Save/load true 4-bit Q4_0 GGUF v3 archives (`add_q4_tensor`, `set_meta_u64`/`get_meta_u64`) paired with built-in longest-match BPE `Tokenizer` (`add_token`, `vocab_size`, `encode`, `decode`) for complete zero-leak pure-Axiom multi-layer LLM inference.
- **Shared Linear-Scan Liveness Register Allocator (ARM64 + x86_64) & AST Copy/Constant Propagation (`src/backend/regalloc.rs`, `src/opt/egraph.rs`)**:
  - **Poletto & Sarkar Linear-Scan Regalloc**: Shared across BOTH ARM64 (`X19..X26`) and x86_64 (`RBX, R12..R15`), computing exact live intervals across branches, loop back-edges, and auto-drops — packing 16 sequential locals into just **2 hardware registers (`0` stack spills, `14` regs reused, `270M calls/s` in `--jit`)**!
  - **AST Copy/Constant Propagation & Dead-Let Elimination**: Propagates immutable constants/copies into E-Graph equality saturation and eliminates dead pure bindings before codegen.
- **Pure-Axiom Q4_0 LLM Inference Stack, 355.7 GB/s Metal 3 Q4_0, Multi-Tensor GGUF v3 & Concurrent Parameterized `HttpRouter` (`runtime/axiom_silicon.m`, `axiom_portable.c`)**:
  - **Programmable 4-Bit Q4_0 & 355.7 GB/s 8-Row/TG `half4` Metal 3 Decode**: `Tensor.quantize_q4()` + `Tensor.matmul_q4(x)` runs user 4-bit quantized weights directly on Apple Silicon Metal 3 (`4096×4096` in **`0.229 ms`**) alongside upgraded 8-row/TG shared-bias `Gpu.gemv_q4_f16` (**`16384×16384` in `0.425 ms` = `355.7 GB/s`**), plus `Tensor.rope(pos)`, `Tensor.silu()`, `Tensor.transpose()`, and `Tensor.argmax()`.
  - **Multi-Tensor GGUF v3 Archives (`Gguf.new`/`add_tensor`/`save`/`open`/`count`/`get_tensor`)**: Save and reload full multi-layer LLM checkpoints (named tensors) in standard GGUF v3 binary format (`uses { Fs }`).
  - **Concurrent Multi-Threaded Parameterized `HttpRouter` & `Net.http_post`**: Detached worker-thread POSIX HTTP/1.1 router supporting `route_method("GET", "/users/:id", "user=:id")`, `route_method("POST", "/echo", "echo=:body")`, dynamic `:param` / `:body` substitution, and Zero-Trust `Tainted<str>` responses.
- **Ergonomic `[a, b, c]` Vec Literals, `v[i]` Indexing, `for x in vec`, Z3 Bounds-Check Elimination & Z3 Termination Proofs (`src/opt/mono.rs`, `src/verify/smt.rs`)**:
  - **First-Class Collection Ergonomics**: Write `let mut v = [10, 20, 30]; v[1] += 5; for x in v { ... }` across `Vec`, `Vec<f64>`, `Vec<str>`, and `Map`, while statically rejecting immutable mutations (`IMMUTABLE_MUTATION`).
  - **Automatic Bounds-Check Elimination**: `mono.rs` statically proves `0 <= i < v.len()` on non-resizing loops and lowers `v[i]` / `v[i] = x` into zero-overhead `get_unchecked` / `set_unchecked`.
  - **Z3 Formal Termination Proofs (`decreases <expr>`)**: Mathematically proves both recursive `fn` termination (`decreases n`, entry `>= 0` & strictly decreasing at every recursive call) AND `while` loop termination (`while i < n decreases n - i`), rejecting infinite recursion and non-terminating loops with concrete counterexamples!
- **Zero-LLVM 128-Bit ARM64 NEON & x86_64 SSE2 4× SIMD Auto-Vectorization & Sub-0.3ms JIT (`src/backend/codegen_arm64.rs`, `codegen_x86_64.rs`, `src/opt/mono.rs`)**:
  - **Direct Hardware SIMD Emission (ZERO LLVM!)**: Bounds-elided `Vec`/`Vec<f64>` loops automatically lower into 5-instruction 32-byte/iter **`LDP Q2, Q3, [X12], #32; ADD/FADD/EOR V4.2D/V5.2D`** (ARM64 NEON) or **`MOVDQU XMM2/XMM3; PADDQ/ADDPD/PXOR XMM4/XMM5`** (baseline x86_64 SSE2) streaming loops — eliminating 100% of per-element FFI calls (**`0.085 ms` JIT compile, ~7.3× faster 10M Vec sum!**), alongside 4×-unrolled NEON/SSE2 compute reductions (**10M XOR hash in `9.63 ms`**)!
  - **Memoized `comptime` Folding**: Process-cached, auto-memoized `comptime(...)` speeds up `v18_transcendence.ax --jit` compilation **3.44× (`1.84 ms` → `0.535 ms`)**.
- **One-Command `axiom ship` (Auto-Heal → Certified Binary) & Whole-Repo Semantic Impact Analyzer (`axiom impact`) (`src/ai/ship.rs`, `acp.rs`)**:
  - **Autonomous `axiom ship <spec.ax> -o <bin>` (MCP `axiom_ship`)**: Runs Auto-Fix → Spec Synth → Tier 0 + Z3 Safety & Termination → In-Process `--jit` Concolic Fuzzing (`108M exec/s`) + **Automatic Fuzz-Heal Guard Repair** (heals hidden `x == 1337` bugs under Axiom Lock!) → Tests → Native Build → SHA-256 `AXCERT01` Proof Certificate + Offline Self-Check in **`12.09 ms`**!
  - **Whole-Repo `axiom impact <dir> <symbol>` (MCP `axiom_impact`)**: Scans all `.ax` files to compute direct & transitive callers, affected files, affected Z3 theorems, affected `test` blocks, and capability blast radius — cutting AI context by **`99.6%`** (`~44 / 11,562` tokens across 31 files)!
- **Self-Certifying Fixed-Point Self-Hosted Compiler (`bootstrap/axiomc_self.ax`)**:
  - Self-hosted `--arm64-cert` and `--x86_64-cert` emit unsigned `AXCERT01` records. Use `axiom verify-bin <binary> --integrity-only` to check their checksums.
- **Zero-Copy Metal 3 GPU `Tensor`, Native GGUF v3 & Autoregressive `KvCache` (`runtime/axiom_silicon.m`, `axiom_portable.c`)**:
  - **Zero-Copy Metal 3 `simdgroup_float8x8` `Tensor.matmul` & GPU `add`/`gelu`**: Programmable 16KB page-aligned `Tensor` operations automatically dispatch zero-copy (`newBufferWithBytesNoCopy`) onto Apple Silicon Metal 3 GPU — **`Tensor.matmul(2048×2048)` FP32 in `4.071 ms` (`4.22 TFLOPS` end-to-end)**, **`256×256` in `0.233 ms`**, **20-step Autograd SGD in `0.263 ms`**, running identically across Interpreter, LLVM Native, and Zero-LLVM `--jit`!
  - **16-Row Vectorized `half4` Metal 3 Q4_0 4-Bit LLM Decode (`Gpu.gemv_q4_f16`)**: 4 rows/simdgroup sharing `8× half4` X loads in registers — **`16384×16384` (151 MB) in `0.449 ms` (`336.4 GB/s`, 2.71× faster than v1.7!)**, **`16384×8192` (75.5 MB = 70B FFN) in `0.291 ms` (`259.0 GB/s`)**!
  - **Native GGUF v3 Binary Weights (`Tensor.save_gguf`/`load_gguf`) & Causal `KvCache` (`KvCache.new`/`append`/`len`/`attend`)**: Zero-dependency GGUF v3 binary weight serialization (gated by `uses { Fs }`) and multi-token scaled dot-product autoregressive KV-cache inference.
- **Compile-Time Escape-Proven O(1) Bump `arena { ... }`, Multi-Route POSIX `HttpRouter`, `f"..."` Interpolation & `match` Guards (`src/verify/check.rs`, `src/verify/check/arenas.rs`, `src/frontend/parser.rs`)**:
  - **Escape-Proven O(1) Bump Arena (`arena { ... }` + `Arena.freed_bytes()`)**: Tier 0 statically proves no arena-scoped handle (`Vec`, `Map`, `StrBuf`, `Tensor`, `KvCache`, `HttpRouter`, `str`) escapes `arena { ... }` into an outer variable or container, a table, a channel, a task or a result, also through calls and closures (`ARENA_ESCAPE_VIOLATION`), while scalars, literals and values from outside the arena can leave it — reclaiming **`32.77 MB` across 1,000 iterations in `216.9 µs` (`0.217 µs/iter`, ZERO GC, ZERO lifetime annotations)**!
  - **Multi-Route Native POSIX `HttpRouter` (`HttpRouter.new`/`route`/`serve`)**: Zero-dependency `AF_INET` multi-route HTTP/1.1 server with ephemeral port `0`, exact path dispatch, `200 OK`/`404 Not Found`, and Zero-Trust `Tainted<str>` client reads.
  - **Zero-Cost String Interpolation (`f"tier={x}, ok={flag}"`) & `match` Variable Binding + `if` Guards**: Type-safe `f"..."` interpolation enforcing `INFO_FLOW_SECRET_LEAK` and `Tainted` propagation, plus `match x { v if v >= 90 => ... }` across Interpreter, LLVM, ARM64 JIT, and x86_64 JIT!
- **Proof-Carrying Native Binaries (`--cert` / `axiom verify-bin`) & Autonomous AI Verification Loop (`axiom verify-loop` / MCP `axiom_verify_loop`) (`src/ai/cert.rs`)**:
  - **Signed native binaries** use `axiom build <file.ax> --cert --sign-key seed.bin` and `axiom verify-bin <binary> --trusted-key public.bin`. The Ed25519 signature authenticates the binary digest and the compiler’s report. Check the per-function Tier 1 results separately. [Certificate format and trust policy](docs/certificates.md).
  - **Single-Call Autonomous AI Verification Loop (`axiom verify-loop` / MCP `axiom_verify_loop`)**: Runs Auto-Fix → Spec Synth (`?synth`) → Tier 0 → Multi-Core Z3 → Embedded Tests → `--jit` Concolic Fuzzing (100K+ execs) → AI Performance Oracle → Proof Certificate Metadata in **one call (`53 ms`)**!
- **Full Cross-Platform Linux x86_64 `--jit` Parity (`src/backend/codegen_x86_64.rs`)**:
  - Register-flattened `struct` (`RAX`/`RDX`/`RCX`/`R8`), payload `enum`/`match` with `Pattern::Bind` & `if` guards, direct-mapped 2048-slot L1 `@memo` hardware cache, `arena`, `f"..."`, `GGUF`/`KvCache`/`HttpRouter`, and SSE2 `f64` — verified live on **Linux x86_64 `ubuntu-latest` CI** alongside Apple Silicon `macos-latest`!
- **Modernized Fixed-Point Self-Hosted Compiler (`bootstrap/axiomc_self.ax`)**:
  - Now natively compiles `comptime(...)` constant folding, `trait`/`impl` zero-cost static dispatch (`@s1_impl_<Ty>_<meth>`), `f64` IEEE-754 arithmetic, and `Vec`/`Map` collections — while preserving **100% bit-for-bit fixed-point convergence** across 22 SoA tables, 113 functions, 32,008 tokens, and 748,717 bytes of LLVM IR (`SHA-256(stage2.ll) == SHA-256(stage3.ll)` in **`1,557 ms`**)!
- **Compile-Time Metaprogramming (`comptime`), Zero-Cost Static `trait`/`impl` & `?` Error Propagation (`src/opt/mono.rs`, `src/verify/check.rs`)**:
  - **Pure `comptime(expr)` Folding**: Statically enforces purity (`COMPTIME_IMPURE` rejects side effects at Tier 0) and folds arbitrary pure computations (`comptime(fib(20))` → `6765`) at compile time with **`0 ns` runtime overhead**.
  - **Zero-Cost Static `trait`/`impl` & `?` Propagation**: Enforces trait completeness (`TRAIT_MISSING_METHOD`), monomorphizes every `impl Trait for Type` method into direct static calls (`0 ns`, zero vtables, zero heap boxing), and supports ergonomic `expr?` propagation over typed `fails { ... }` clauses.
- **Typed `Vec<f64>`/`Vec<str>`, `Map<str, u64>`, Race-Free `Channel` + `spawn` & Zero-Dependency Native POSIX `Http`**:
  - **Compile-Time Race-Free `spawn` + `Channel`**: Statically rejects mutating outer variables/collections inside `spawn { ... }` (`DATA_RACE_SPAWN_SHARED_MUT`), while allowing thread-safe `Channel.new()` (`send`/`recv`/`len`) over real OS detached `pthreads` + mutex/condvar in native binaries.
  - **Zero-Trust Native POSIX Socket HTTP/1.1 (`Net.http_serve` / `Net.http_get`)**: Built-in `AF_INET` loopback server & client (`uses { Net }`), automatically typing `Net.http_get(...)` responses as `Tainted<str>` until explicitly validated with `sanitize(...)` (**`115 µs` / request = `8,697 req/s`** sequential loopback!).
- **233M-Exec/s In-Process `--jit` Concolic Fuzzer (`axiom fuzz` / MCP `axiom_fuzz`), Zero-Trust C Bindgen (`axiom bindgen`) & AI-Native LSP v2 (`src/ai/fuzzer.rs`, `bindgen.rs`, `lsp.rs`)**:
  - **Million-Exec/s In-Process JIT Concolic Fuzzer**: Combines AST magic-literal extraction (`c-1, c, c+1`) with a zero-disk native `--jit` xorshift64 loop (**`233.3 MILLION execs/sec`** — 5M iterations in **`21.43 ms`** on Apple M5 Max!), automatically delta-shrinking hidden bugs (`x == 1337`) and emitting ready-to-paste `test "fuzz_regression_..."` blocks!
  - **Zero-Trust C Header Bindgen (`axiom bindgen <header.h>`)**: Parses C `.h` function prototypes directly into Tier-0-verified Axiom `extern fn` declarations with automatic `uses { Ffi }` & `Tainted<T>` enforcement.
  - **AI-Native LSP v2 (`axiom lsp`)**: Adds live Performance Oracle badges (`⚡ Z3-proven O(1) closed-form`) to CodeLens, Z3 Refinement Type definitions to Hover, and **1-click `✨ Synthesize ?synth via Z3`** to CodeActions!
- **Cross-Platform Sub-ms Direct Machine Code, Zero-LLVM JIT Runtime Bridge & Hardware Register Allocator (`src/backend/codegen_arm64.rs`, `codegen_x86_64.rs`, `jit_rt.rs`)**:
  - **Zero-LLVM Native Runtime Trampoline Bridge (`--jit`)**: Both Apple Silicon `MAP_JIT` and Linux x86_64 `mmap(RWX)` JIT invoke compiled-in native `libaxiom_rt.a` symbols (`Vec`, `Map`, `Str`, `Fs`, `Json`, AND Apple Metal 3 `Gpu.*`!) via single-instruction `BLR X16` / `CALL R11` — compiling full apps (`examples/v16_singularity.ax`: Z3 Refinements + `Vec` + 3 Closures + `Json` + `Str` + **Metal 3 FlashAttention-2 & Transformer Block**) in **`0.236 ms`** (`236 µs`, ZERO LLVM/clang/ld/disk I/O)!
  - **Register-Allocated Direct Linux x86_64 ELF64 (`axiom build --target x86_64-fast`) & Linux `mmap(RWX)` JIT**: Hardware callee-saved register allocation (`RBX`/`R12..R15`), SSE2 `f64`, TCO, raw Linux `SYSCALL` (`SYS_write`/`SYS_exit`), standalone `3,438 B` static ELF64 in **`0.449 ms`** (ZERO LLVM/gcc/ld/libc!).
  - **Apple Silicon `MAP_JIT` & `--fast` ARM64 Mach-O**: Register-promoted `struct` (`X0..X3`), payload `enum`/`match`, `f64`, `MADD`/`MSUB`, `UBFM`, `CSEL`, inline `SVC #0x80` `Console.print`, TCO, `@memo`, and disk-persisted CSG machine-code + Z3 theorem caching (**`0.124 ms` compile — 1,156× faster than `clang -O3`**, **`1.58 µs`** JIT run on `v14_zero_latency_jit.ax`!).
- **Z3 Refinement Types, Zero-Cost Static Closures (`|x| ...`) & Zero-Trust `Str`/`Fs`/`Json` Stdlib (`src/opt/mono.rs`, `src/verify/smt.rs`)**:
  - **Z3 Refinement Types (`type Port = u64 where self >= 1 && self <= 65535;`)**: Predicates attach directly to types and automatically propagate as Z3 assumptions & proof obligations across parameters, `let` bindings, call sites, and returns — proving `safe_next_port` and rejecting `buggy_next` (`p=65535`) & `bad_caller(0)` with ZERO hand-written `requires`/`ensures`!
  - **Zero-Cost Static Defunctionalized Closures (`v.map(|x| ...)`, `v.filter(|x| ...)`, `v.fold(0, |a, x| ...)`)**: Statically compiled into tight specialized inline loops in `mono.rs` (`0 ns` dynamic dispatch, zero heap closure frames, runs natively on LLVM + Apple Silicon `MAP_JIT` + Linux x86_64 `mmap` JIT!).
  - **Native `Str` & Zero-Trust Capability-Gated `Fs`/`Json`**: `Str.len`/`eq`/`contains`/`concat`/`to_u64`, `Fs.read_text` (`uses { Fs }`, returns `Tainted<str>` until `sanitize(...)`), `Fs.write_text`, `Json.get_u64`/`get_str` (`Tainted<T>`).
- **Z3 Mathematical Equivalence Diff Prover (`axiom diff-verify`) & Spec-Driven Synthesis (`axiom synth`) (`src/ai/synth.rs`)**:
  - **Proof-Carrying AI PR Review (`axiom diff-verify <old.ax> <new.ax>` / MCP `axiom_diff_verify`)**: Mathematically proves $\forall x.\; f_{\text{old}}(x) \equiv f_{\text{new}}(x)$ via Z3 across refactors (even slow $O(n)$ `while` loops refactored to $O(1)$ closed forms or `* 8` → `<< 3`!), catches off-by-one divergences with concrete counterexamples, and enforces Axiom Lock (`CONTRACT_WEAKENED`).
  - **Spec-to-Code Synthesis (`axiom synth <spec.ax>` / MCP `axiom_synth`)**: Takes a spec-only file (`requires`/`ensures`/`test` + `?synth` holes) and synthesizes a Z3-proven, 100% test-passing implementation automatically (`sat_sub`, `max3`, `safe_div`, `abs_diff`, `clamp`).
- **Compile-Time Zero-Data-Race Structured Concurrency (`par_for` & `parallel`) + Zero-GC Arena `Vec` & `Map`**:
  - **Provably Race-Free Multi-Core (`par_for` / `parallel { ... }`)**: Tier 0 statically rejects shared outer mutable captures (`DATA_RACE_SHARED_MUT`), cross-row table aliasing (`DATA_RACE_TABLE_ALIAS`), and conflicting concurrent table writes (`DATA_RACE_CONFLICT`) in **0 ms** — then lowers directly to Apple Silicon GCD (`dispatch_apply`) or Linux POSIX `pthreads` with **ZERO `Arc<Mutex<T>>`, ZERO `Send`/`Sync` lifetimes, and `5.68×` multi-core speedup on 10M rows (`135.27 ms` → `23.83 ms`)**!
  - **Zero-GC, Zero-Lifetime Standard Collections (`Vec` & `Map`)**: Built-in mutable-value-semantics `Vec.new()` (`push`/`get`/`set`/`len`/`pop`/`sum` via ARM64 NEON SIMD) and open-addressed FNV-1a `Map.new()` (`set`/`get`/`has`/`len`/`remove`), statically enforcing `IMMUTABLE_MUTATION` without borrow-checker syntax or GC pauses (`1M Vec push + NEON sum + 100K Map set/get` in **`11.19 ms`**).
- **AI Cross-Language Migrator (`axiom migrate`) & Zero-Supply-Chain-Poisoning Package Sandbox (`axiom pkg`) (`src/ai/migrate.rs`)**:
  - **1-Command Migration (`axiom migrate <file.{py,go,rs,blood}>` / MCP `axiom_migrate`)**: Auto-detects Python/Go/Rust/Blood, translates into clean Axiom, runs `auto_fix_source` + `explain_module_perf`, and immediately unlocks Z3-proven $O(\log n)$ matrix fast-pow and $O(1)$ closed-form loop collapse on migrated code!
  - **Capability-Sandboxed Packages (`axiom pkg [dir]` / `axiom.toml`)**: Statically audits `[capabilities]` (`allow`/`deny`) across every file & dependency + verifies CSG semantic hashes (`csg_hash`), blocking supply-chain poisoning (`CAPABILITY_SANDBOX_VIOLATION` / `CSG_HASH_MISMATCH`) at compile time before a single line executes.
- **AI-Native Compiler Protocol v1.5 (`src/ai/oracle.rs`, `acp.rs`, `autofix.rs`, `patch.rs`, `migrate.rs`)**:
  - **Z3 CEGIS Branched Code Synthesis (`axiom fix`)**: True Counterexample-Guided Inductive Synthesis over `requires`/`ensures` + `test` blocks — automatically synthesizes & Z3-proves 1-level (`abs_diff`) and 2-level nested (`clamp`) piecewise `if/else` implementations from `?hole`s!
  - **Time-Travel Counterexample Trace Debugger (`axiom trace` / MCP `axiom_debug_trace`)**: Automatically hydrates Z3 `ProofFailed` counterexamples (including ACID `table` rows & linear `typestate` structs!) and failing `test` blocks into deterministic step-by-step branch/variable JSON traces pinpointing the exact failure line.
  - **Multi-File Workspace Blast-Radius Context Pack (`axiom context-pack <dir> --focus <fn> --hops 1`)**: Cross-file CSG call/type BFS slices only the focused symbol + 1-hop callers/callees/types — compressing the 31-file repository from `~46,413 → ~53` tokens (**875.7× compression, 99.89% tokens saved**!).
  - **AI Performance Oracle (`axiom explain` / MCP `axiom_perf_explain`) & Speculative Parallel Patch Tournament (MCP `axiom_tournament`)**: Explains every fired/missed optimization and races $K$ AI candidate bodies in parallel with Axiom Lock + Z3 + `--fast` ARM64 scoring.
  - **Anti-Hallucination Cross-Language Syntax Normalizer (`axiom fix`)**: Automatically heals LLM slips from Rust/Blood/Go/Python (`module x;`, `Enum::Var`, `effect { op ... }`, `-> ()`, `:=`, `elif`) + atomic `PatchOp::Batch` (`AddFn`, `AddTest`, `FillHole`).
- **Multi-Core Concurrent Z3 Daemon Pool + Disk Theorem Cache (`src/verify/z3_pool.rs`, `smt.rs`, `incremental.rs`)**: Up to 8 concurrent warm `z3 -in -smt2` workers + `RwLock` SHA-256 query cache + persistent disk `unsat` theorem cache + path-sensitive `IfExpr` verification — running all **47 tests in `2.27 seconds`**!
- **Algorithmic Complexity Collapse ($O(k^n)/O(n^2)/O(n) \to O(1)/O(\log n)$) & Hybrid NEON / Metal 3 Routing (`src/opt/egraph.rs`, `runtime/axiom_silicon.m`)**:
  - **General $k$-th Order Linear Recurrence Companion Matrix Fast-Pow ($k \in \{2, 3\}$)**: Automatically verifies & collapses `fib`, `fib_mod`, 2nd-order Pell (`pell_mod(1e9, 1e9+7)`), AND **3rd-order Tribonacci (`trib_mod(1e9, 1e9+7)`)** into $O(k^3 \log n)$ loops (**`1.58 µs`** combined in `MAP_JIT`!).
  - **Z3-Proven Linear, Step-`s`, Quadratic, Cubic ($\sum i^3$) & Nested $O(n^2) \to O(1)$ Loop Synthesis**: Pure polynomial `QF_NRA` ($\mathbb{Z} \subset \mathbb{R}$) inductive divisibility proofs across both `while` and `for i in 0..n` loops, compatible across Z3 4.8.x–5.x!
  - **Hybrid ARM64 NEON SIMD / Metal 3 GPU Table Dispatch**: Small/medium SoA tables (`< 65,536` rows) hit zero-latency 128-bit ARM64 NEON (`vld1q_u64`/`vaddq_u64`); large tables auto-dispatch zero-copy to Metal 3 GPU!
- **Apple Silicon Metal 3 Hardware Tensor-Core Transformer & Dual-Column `@gpu fn` (`Gpu.flash_attention_f16` / `transformer_block_f16` / `softmax` / `matmul_f16_relu` / `rmsnorm` / `mlp_f16`)**:
  - **Hardware `simdgroup_half8x8` FlashAttention-2 (`Gpu.flash_attention_f16`, $D=64, B_r=32, B_c=32$, $O(N)$ DRAM, ZERO $O(N^2)$ matrix!)**: 4-simdgroup hardware MMA + warp-shuffle online softmax — **`N=2048` in `0.523 ms` (`2.05 TFLOPS`)**, **`N=4096` in `0.878–1.150 ms` (`3.74–4.89 TFLOPS`)**!
  - **Single-CommandBuffer Full Transformer Block (`Gpu.transformer_block_f16`)**: Fuses `RMSNorm → Simdgroup FlashAttention-2 → Residual → RMSNorm → GeLU FFN → Residual` in ONE GPU submission — **`N=2048` in `0.193 ms` (`5.55 TFLOPS`)**, **`N=4096` in `0.738 ms` (`5.82 TFLOPS`)**!
  - **Dual-column maps** use `Table.gpu_apply2` to update a column from two inputs. See [custom GPU maps](#custom-gpu-maps) for execution and fault handling.
  - **Single-CommandBuffer 2-Stage `Gpu.softmax`**: **`4.19M` floats in `0.430 ms` (`78.0 GB/s`)**!
  - **Single-Pass Fused `Gpu.matmul_f16_relu`**: **`2048×2048` in `1.282 ms` (`13.40 TFLOPS` end-to-end)**, **`4096×4096` in `11.14 ms` (`12.34 TFLOPS` sustained end-to-end)**; pure `Gpu.matmul_f16` hits **`9.02 ms` (`15.23 TFLOPS`)**!
  - **Fused `Gpu.matmul_f16_gelu` (`4096×4096`: `17.31 ms` / `7.94 TFLOPS`)**, **2-Stage Single-CommandBuffer `Gpu.rmsnorm` (`4.19M` floats in `0.192 ms` = `175 GB/s`!)**, and **Single-CommandBuffer 2-Layer Transformer `Gpu.mlp_f16` (`2048×2048`: `4.643 ms` = `7.40 TFLOPS`)**!
- **Zero-Cost Static Algebraic Effects (`effect` / `handle`) — Surpassing Blood at `0 ns` Overhead**: Define custom `effect` interfaces and handle them exhaustively via `handle expr with Eff { ... }`. Tier 0 enforces exhaustiveness and effect discharge; `src/opt/mono.rs` statically monomorphizes and inlines handlers at compile time with **zero runtime dispatch or continuation frames**.
- **Full General-Purpose Expressiveness (`fn<T>`, `enum` + Exhaustive `match`, `f64`, Bitwise `& | ^ << >>`, `test`)**: Compile-time monomorphized generic functions, non-linear copyable `enum` sum types with exhaustiveness checking, IEEE-754 `f64` floats, bitwise operators, and first-class `test "..." { assert_eq(...); }` blocks (`axiom test`).
- **True Fixed-Point Self-Hosting Compiler — 357,000 LOC/s (`bootstrap/axiomc_self.ax`, `axiom bootstrap`)**: A complete self-hosting Axiom compiler (4,134 LOC, 91 functions, 20 zero-lifetime SoA columnar tables incl. O(1) `FnHash` open-addressed hash table) written **100% in Axiom itself**!
  - **100× Faster Self-Compilation (`1,160 ms` → `11.57 ms` warm)**: O(1) cached string lengths + O(1) `FnHash` compile all 4,134 lines (24,947 tokens, 4/4 Z3 formal proofs, 589.3 KB LLVM IR) in **`11.57 ms`** (**357,303 LOC/s**!).
  - **Built-in Interprocedural Z3 Formal Verifier**: `axiomc_stage2` parses `requires`/`ensures` contracts into SMT-LIB2, calls the persistent Z3 daemon directly, **proves its own 4 lexer contracts (`4/4 PROVEN`) during self-compilation**, proves cross-file contracts, and rejects violated contracts with exit code 5.
  - **Built-in Multi-File Module Loader (`import <mod>;`)**: Deduplicated BFS resolution of diamond multi-file workspaces (`examples/bootstrap_multifile/`).
  - **Direct WebAssembly 1.0 Binary Backend (`--wasm`)**: Compiles `.ax` directly to standalone `.wasm` binaries (205 bytes for `bootstrap_target.ax`) in **`2.91 ms`** with **ZERO LLVM / ZERO `clang`**.
  - **Optimizing Direct Apple Silicon ARM64 Mach-O Backend (`--arm64`)**: Hardware register allocation (`X19..X26`), **Register-Direct Compare-Branch Fusion (`CMP + B.cond`, 5-instruction inner loops!)**, register-direct arithmetic, compile-time constant folding, and **O(1)-stack Tail-Call Elimination (TCO)**, emitting signed Mach-O 64-bit binaries with embedded SHA-256 `LC_CODE_SIGNATURE` in **`3.52–5.03 ms`** (ZERO LLVM / ZERO `clang` / ZERO `ld` / ZERO `codesign`!).
  - **Fixed-Point Convergence (`--llvm`)**: Stage-0 (Rust) → `axiomc_stage1` → `stage2.ll` → `axiomc_stage2` → `stage3.ll` where **`SHA-256(stage2.ll) == SHA-256(stage3.ll)`** (580,828 bytes **100% bit-for-bit identical**!).
- **Self-Verifying E-Graph Optimizer + Bitwise Strength Reduction + GPU Kernel Fusion (`src/opt/egraph.rs`)**: Algebraic factoring, power-of-2 bitwise strength reduction (`* 8` → `<< 3`, `/ 4` → `>> 2`, `% 16` → `& 15`), Z3-proven closed-form loop synthesis, and multi-stage GPU pipeline fusion (`add_all` + `map_gpu` + `sum` → single-pass `map_reduce_sum_gpu`), where **every rewrite is mathematically verified via Z3 Translation Validation**.
- **Native IDE Language Server (`axiom lsp`) + MCP (`axiom mcp`) + Web Studio (`axiom studio`)**: Zero-dependency JSON-RPC 2.0 LSP bringing live Tier 0 + Z3 counterexample diagnostics, inline **`✓ Z3 Proven` CodeLens**, CSG Hover, and **1-click Axiom Auto-Fix CodeActions** into VS Code, Cursor, Neovim, and Zed.
- **Zero-Lifetime Memory & Security Safety (Tier 0)**: Mutable Value Semantics (`x: T`, `mut x: T`, `take x: T`), compile-time aliasing rejection, affine/linear `typestate` state machines (preventing double-spend), explicit typed effects (`uses`/`fails`), static Information-Flow Security (`Secret<owner, T>`, `Tainted<T>`, `audit declassify`), and `@server`/`@client` tier boundary verification.
- **Modular Interprocedural & Inductive Loop Z3 Proofs (Tier 1)**: Path-sensitive symbolic execution + SMT Array theory for `table` columns + **Hoare Inductive Loop Invariants** (`while cond invariant { ... }`). Automatically proves `u64` overflow/underflow safety, call-site preconditions, loops for all inputs, and `requires`/`ensures` postconditions (`old(...)`), returning structured minimal counterexamples on failure.
- **1-Command Auto-Repair, SyGuS Hole Synthesis & Automatic Loop Invariant Inference (`axiom fix`)**: Infers missing `uses`/`fails`, inserts `mut`/`take`, synthesizes Z3 overflow guards, synthesizes `?hole` expressions, AND **automatically infers & Z3-proves inductive `while` loop invariants** via postcondition generalization.
- **Deterministic cluster simulator** (`axiom cluster-sim`, MCP `axiom_cluster_sim`) explores packet reordering, drops and duplicates and shrinks failing schedules while preserving message dependencies.
- **Custom `@gpu fn` → Apple Metal Shading Language (MSL) Compiler (`src/backend/codegen_metal.rs`)**: Write ordinary memory-safe, Z3-proven `@gpu fn` functions and execute them zero-copy over 16KB page-aligned Unified Memory SoA tables directly on **Apple Silicon Metal GPU** via `Table.gpu_apply`.
- **Zero-Trust Safe FFI (`extern fn`)**: Call native C/Rust symbols directly via LLVM with zero runtime overhead, while Tier 0 automatically requires `uses { Ffi }` and wraps every foreign return value in `Tainted<T>` until explicitly validated by `sanitize(...)`.
- **Peak Hardware Performance (LLVM + SoA + Apple Metal GPU)**:
  - Compiles `.ax` to standalone `-O3 -mcpu=native` native binaries (`axiom build`) with **16KB page-aligned True SoA columnar tables**, LLVM `noalias` on `mut` params, and **Proof-Guided Optimization** (`add nuw` / `sub nuw` overflow-check elision on Z3-proven functions).
  - Declarative `Table.map_gpu` dispatches zero-copy directly onto **Apple Silicon Metal GPU** via Unified Memory (`newBufferWithBytesNoCopy`), paired with 16-way parallel NEON SIMD reductions (`Table.sum`, `Table.fill_seq`).
- **Full-Stack Multi-Tier Split + Wasm 1.0 + ACID SQLite (`axiom split` / `axiom serve`)**:
  - Splits a single `.ax` file into `server.ax` + `client.wasm` (zero-dependency Wasm 1.0 binary, **187 bytes** for billing client!) + `schema.sql` + `rpc_manifest.json` + `client_bridge.mjs`, statically proving zero `Secret` leakage across tiers.
  - `axiom serve` runs a live HTTP/RPC server backed by real ACID `libsqlite3` FFI persistence.
- **Native AI Agent Toolchain (`axiom slice`, `axiom patch`, `axiom audit`, `axiom mcp`, `axiom studio`)**:
  - Content-Addressed Semantic Graph (CSG) + Salsa-style **Incremental Early Cutoff** proof cache (`--incremental`).
  - Atomic transactional AST patching (`axiom patch`) with **Axiom Lock** (prevents AI from weakening human specs) and automatic rollback.
  - Native JSON-RPC 2.0 MCP stdio server (`axiom mcp`) + zero-config interactive Web IDE (`axiom studio`).

---

## Architecture Layout

```text
src/
├── main.rs                    # Thin CLI entry point
├── cli.rs                     # CLI command dispatch & flag handling
├── lib.rs                     # Public crate facade & re-exports
├── frontend/                  # AST, lexer (`::`), parser (generic ADTs), canonical formatter, hygienic namespaces (`namespaces.rs`), multi-file workspace loader
├── verify/                    # Tier 0 static safety checker, persistent Z3 daemon pool (`z3_pool.rs`), Tier 1 Z3 SMT verifier, CSG, incremental cache
├── opt/                       # True SSA Middle-End IR (`ssa.rs`), concurrent pthread & `Channel<Struct>` lowering (`concurrent.rs`), generic ADT & `impl<T>` monomorphization (`generic_types.rs`), nested-struct cross-fn SoA `Vec<Struct>` (`soa_vec.rs`), interprocedural MVS `take` & auto-drop (`drop_pass.rs`), trait-bounded specialization (`mono.rs`), E-Graph + Z3 closed-form synthesis (`egraph.rs`)
├── backend/                   # SSA-Direct 3-op ARM64 (`codegen_ssa_arm64.rs`) & x86_64 (`codegen_ssa_x86_64.rs`) + 4× unrolling, CSG incremental multi-core JIT + `axiomd` daemon (`inc_jit.rs`), shared Linear-Scan regalloc (`regalloc.rs`), direct ARM64 Mach-O (`codegen_arm64.rs`) & Linux x86_64 ELF64/JIT (`codegen_x86_64.rs`), LLVM native SoA, `@gpu fn` -> Metal MSL, Wasm 1.0, multi-tier splitter
├── stdlib/                    # Opaque resource types, interpreter dispatch and std_ffi.ax
├── runtime/                   # Deterministic Virtual World interpreter, Tier 2 simulator, SQLite store, HTTP/RPC server
├── ai/                        # Agent Compiler Protocol (ACP/MCP), Zero-Miscompilation Differential Fuzzer (`diff_fuzz.rs`), `AXDBG01` Debug Maps (`debug_map.rs`), AI v3.0 AutoPatch + Spec-First `repo-map` + Z3 `superopt` (`superopt.rs`), transactional AST patcher, CEGIS auto-fix, perf oracle, cross-language migrator & package sandbox (`migrate.rs`), Web Studio
├── bench/                     # 5-part performance suite & objective Axiom vs Rust+SQL+TS vs TypeScript comparison
└── util/                      # Zero-dependency JSON & FIPS 180-4 SHA-256 helpers
runtime/
├── axiom_core.c / .h          # Shared runtime, CPU implementations and platform ABI
├── axiom_events.h             # kqueue / epoll event adapters
├── axiom_silicon.m            # Apple Silicon Metal GPU zero-copy Unified Memory + 16-way GCD SIMD runtime
└── axiom_portable.c           # Portable C fallback runtime for Linux / non-macOS targets
bootstrap/                     # Fixed-point self-hosting compiler (`axiomc_self.ax`) + modular 5-file Stage-1 (`axiomc.ax`)
examples/                  # Proven billing, overflow counterexample, security demo, multi-file escrow, 10M-row GPU, bootstrap target
bench/                         # Idiomatic Rust+SQL+TS and TypeScript reference stacks for objective comparison
docs/DESIGN.md                 # Full Axiom language architecture specification
```

---

## Measured Benchmarks (Apple M5 Max)

| Benchmark | Measured Result |
| :--- | :--- |
| **Zero-Miscompilation Differential Compiler Fuzzer (`axiom diff-fuzz --seeds 500`)** | **`500/500` random stress programs verified in `1.107 s` (`452 progs/s`)**: `1,243` ARM64 + `1,243` x86_64 SSA-direct fns, **`2,003` ARM64 + `4,503` x86_64 spill slots**, `200` 4×-unrolled loops, `5,600` IEEE-754 `f64` ops — **`0` divergences!** |
| **10M-Iter IEEE-754 `f64` 4×-Unrolled Loop — Axiom v3.1 `--jit` vs `clang -O3`** | **Axiom v3.1 `--jit`: `12.736 ms` exec + `0.416 ms` compile (`13.167 ms` total, 104 insns)** vs **`clang -O3`: `14.455 ms` exec + `111.76 ms` compile (`126.22 ms` total)** — **`1.14×` faster runtime, `268×` faster compile, `9.59×` faster end-to-end!** |
| **Non-Blocking `kqueue` Async HTTP Reactor (`router.serve_async(0)`) in `--jit`** | 200 live TCP HTTP/1.1 requests invoking dynamic JIT Axiom `route_fn` callback in **`21.846 ms`** (**`109.2 µs/req` = `9,155 req/s`** sequential loopback, ZERO thread-per-connection!) |
| **Full `v31_ironclad_production.ax` Showcase in Zero-LLVM `MAP_JIT`** | **`2.344 ms` compile** + **`394.2 µs` exec** (`2.772 ms` total, 651 insns): 22-var spilling + `f64` 4× unroll + capturing closures + `Str`/`Time` stdlib + live `kqueue` async HTTP reactor! |
| **10M-Iter Inlined `ssa_hot` — Axiom v3.0 SSA-Direct `--jit` vs `clang -O3`** | **Axiom v3.0 `--jit`: `11.042 ms` exec + `0.300 ms` compile (`11.390 ms` total, 114 ARM64 insns)** vs **`clang -O3`: `22.290 ms` exec + `102.79 ms` compile (`125.08 ms` total)** — **`2.02×` faster runtime, `342×` faster compile, `11.0×` faster end-to-end** (bit-exact `712959421`)! |
| **201-Function CSG Incremental Multi-Core JIT (`src/backend/inc_jit.rs`)** | **16-Core Cold Compile: `2.373 ms`** (`11.8 µs/fn`) \| **Edit 1 Single Fn Incremental Recompile: `155 µs`** (`200/201` CSG cache hits, `1` recompiled, `~663×` faster than `clang -O3`!) \| Exec: **`125 ns`** |
| **Full `v30_apex_singularity.ax` in Zero-LLVM `MAP_JIT`** | **`0.932 ms` JIT compile** + **`47.4 µs` exec** (`1.029 ms` total, 588 insns): SSA Cross-Fn Inlining + 4× Unrolled SSA-Direct + Z3-Proven `tri_sum` + Real OS Pthread `Channel<Vec>` + Generic `Map<str, u64>` (`0` leaks)! |
| **Superoptimizer** (`axiom superopt`) | Compare measured candidate times and inspect source proof status independently with `--json`. |
| **Spec-First Whole-Repo Semantic Index (`axiom repo-map examples/`)** | **35 `.ax` modules / 176 symbols / 132 fns** (100% bodies stripped): `~15,963 → ~3,366` tokens (**`78.9%` immediate token reduction** across the full repo!) |
| **Self-Certifying Fixed-Point Bootstrap (`axiom bootstrap`, v3.0)** | `stage2.ll == stage3.ll` **100% bit-for-bit identical** (22 SoA tables, 113 fns, 33,078 tokens, 776.2 KB IR in **`1,473 ms`**) + all **90/90 tests passing in `2.49 s`**! |
| **Full `v22_ssa_concurrent_ownership.ax` in Zero-LLVM `MAP_JIT` vs LLVM** | **`1.141 ms` JIT compile** (vs `145 ms` LLVM — **127× faster compile!**) + **`134.8 µs` exec** (`1.314 ms` total, real OS pthreads inside `MAP_JIT`!): SSA IR (`SCCP`/`GVN`/`LICM`/`Bounds`/`DCE`, `2/2` verified) + Concurrent `Channel<Vec>`/`Channel<Tensor>`/`Channel<Job>`/`Channel<f64>` + Generic `Map<K,V>` (`0` leaks)! |
| **Multi-Threaded Pthread `Channel<Vec>`+`Channel<Tensor>` (500 iters = 1,000 moved)** | **`0.258 ms` JIT compile** + **`512.4 µs` exec** (`0.790 ms` total = `512 ns` per cross-thread zero-copy `Vec`+`Tensor` move & auto-drop on real OS pthreads, **`Mem.live_allocs()` delta == `0`**!) |
| **10M-Iter SSA IR Kernel (`SCCP` + Commutative `GVN` + `LICM` + `DCE`) in `--jit`** | **`0.528 ms` JIT compile** (`90` ARM64 insns, 5 loop-invariant ops hoisted to preheader, dead branch pruned!) + **`24.72 ms` for 10M iters (`2.47 ns/iter`)** |
| **Self-Certifying Fixed-Point Bootstrap (`axiom bootstrap`, v2.2)** | `stage2.ll == stage3.ll` **100% bit-for-bit identical** (22 SoA tables, 113 fns, 33,078 tokens, 776.2 KB IR in **`1,428 ms`**) + all **85/85 tests passing**! |
| **Full `v21_ownership_generics.ax` in Zero-LLVM `MAP_JIT` vs LLVM** | **`0.969 ms` JIT compile** (vs `145 ms` LLVM — **150× faster compile!**) + **`60.67 µs` exec** (`1.067 ms` total, 996 insns, `simd-loops=1`): Trait-Bounded `fn<T: Area + Scale>` + Generic `impl<T> Option<T>`/`Result<T,E>` + Cross-Fn `take` Move Pipeline + Nested-Struct Cross-Fn SoA `Vec<Particle>` (`0` leaks)! |
| **Cross-Fn MVS `take` Ownership Pipeline (5K iters = 10,000 moved `Vec`+`Tensor`)** | **`0.279 ms` JIT compile** + **`1.904 ms` exec** (`190 ns` per `make -> borrow -> mut -> take-transform -> take-consume` move, **`Mem.live_allocs()` delta == `0`**, ZERO copies, ZERO double-frees!) |
| **Nested-Struct Cross-Fn SoA `Vec<Particle>` (1K iters = 4,000 col Vecs, NEON)** | **`0.428 ms` JIT compile** + **`205.5 µs` exec** (`205 ns` per 4-column `make -> mut -> borrow -> take` round-trip, `simd-loops=1`, ZERO materialization, **`0` leaks**!) |
| **Self-Certifying Fixed-Point Bootstrap (`axiom bootstrap`, v2.1)** | `stage2.ll == stage3.ll` **100% bit-for-bit identical** (22 SoA tables, 113 fns, 33,078 tokens, 776.2 KB IR in **`1,480 ms`**) + all **80/80 tests passing**! |
| **Full `v20_foundation_singularity.ax` in Zero-LLVM `MAP_JIT` vs LLVM** | **`1.372 ms` JIT compile** (vs `152 ms` LLVM — **111× faster compile!**) + **`1.164 ms` exec** (`2.602 ms` total, 1,027 insns): Zero-Leak Auto-Drop + Generic ADTs + SoA `Vec<Point>` + Live `route_fn` HTTP + Native Q4_0 GGUF KV + BPE `Tokenizer`! |
| **Zero-Leak Deterministic MVS Auto-Drop (10K iters = 30,000 heap objects)** | **`0.157 ms` JIT compile** + **`4.368 ms` exec** (`145.6 ns` per alloc+use+auto-drop, **`Mem.live_allocs()` delta == `0`**, ZERO GC, ZERO lifetimes!) |
| **Shared Linear-Scan Regalloc (16 locals → 2 hw regs, 0 spills, 1M calls)** | **`0.264 ms` JIT compile** (`71` insns, `14` regs reused, `0` stack spills on ARM64 & x86_64!) + **`3.706 ms` for 1M calls (`3.71 ns/call` = `270M calls/s`)** |
| **Dynamic Function-Callback `HttpRouter.route_fn` in Zero-LLVM `MAP_JIT`** | **`0.106 ms` JIT compile** + 200 live TCP HTTP/1.1 requests invoking JIT Axiom callback via `ADR X0` in **`25.41 ms`** (**`127 µs/req` = `7,870 req/s`** sequential loopback!) |
| **Self-Certifying Fixed-Point Bootstrap (`axiom bootstrap`, v2.0)** | `stage2.ll == stage3.ll` **100% bit-for-bit identical** (22 SoA tables, 113 fns, 33,078 tokens, 776.2 KB IR in **`1,513 ms`**) + all **75 tests in `3.16 s`**! |
| **Apple M5 Max 8-Row/TG `half4` Metal 3 Q4_0 LLM Decode & User `Tensor.matmul_q4`** | `16384×16384` (151 MB): **`0.425 ms`** (**355.7 GB/s** peak kernel!) \| Programmable User `Tensor.matmul_q4(4096×4096)`: **`0.229 ms`** end-to-end! |
| **Full `v19_apex_singularity.ax` in Zero-LLVM `MAP_JIT`** | **`0.723 ms` compile** + **`574 µs` exec** (**`1.370 ms` total**, 762 insns, `simd-loops=1`): Multi-Tensor GGUF + Q4_0 `matmul_q4` + `rope`/`silu`/`argmax` + `[a,b,c]` + NEON SIMD + Z3 `decreases` + Parameterized HTTP `GET`/`POST`! |
| **Zero-LLVM `--jit` ARM64 NEON `LDP Q2, Q3` 10M-Elem `Vec` Streaming** | **`0.085 ms` (`85 µs`) JIT compile** \| 2M push + 10M NEON sums: **`4.92 ms`** vs `13.71 ms` scalar `v.get(i)` (**~7.3× faster sum loop**, ZERO FFI calls!) \| 10M XOR 4× NEON: **`9.63 ms`** (`0.96 ns/iter`, `0.207 ms` compile) |
| **One-Command `axiom ship --fast` (Auto-Heal Bug → Native Binary)** | Buggy `x == 1337` spec → Z3 catch → Autonomous Fuzz-Heal → 50K-iter `--jit` fuzz (`108M exec/s`) → Direct ARM64 Mach-O → `AXCERT01` checksum (`66 µs`): **`12.09 ms` total!** |
| **Whole-Repo Semantic Impact Analyzer (`axiom impact examples/ countdown_sum`)** | Scanned **31 files / 111 symbols** → exact callers, affected Z3 theorems, tests & effects in **`~44 / 11,562` tokens (`99.6%` saved!)** |
| **Self-Certifying Fixed-Point Bootstrap (`axiom bootstrap`, v1.9)** | `stage2.ll == stage3.ll` **100% bit-for-bit identical** (22 SoA tables, 113 fns, 32,965 tokens, 772.9 KB IR in **`1,513 ms`**) + `--arm64-cert` / `--x86_64-cert` checked with `axiom verify-bin --integrity-only`. |
| **Multi-Core Z3 Daemon Pool + Full Test Suite** | Parallel `std::thread::scope` + `RwLock` SHA-256 + disk theorem cache: all **69 tests in `2.61 s`**! |
| **Zero-Copy Metal 3 `simdgroup_float8x8` Programmable `Tensor.matmul`** | `2048×2048` FP32: **`4.071 ms`** (**4.22 TFLOPS** end-to-end on user `Tensor`!) \| `256×256`: **`0.233 ms`** \| 20-step Autograd SGD: **`0.263 ms`** |
| **Escape-Proven O(1) Bump `arena { ... }` (1,000 iterations, 32.77 MB reclaimed)** | **`0.061 ms` JIT compile** + **`216.9 µs` total execution (`0.217 µs/iter`)**, ZERO GC, ZERO lifetimes, compile-time `ARENA_ESCAPE_VIOLATION` proof! |
| **Legacy binary integrity check** | Historical `AXCERT01` checksum time of `0.436 ms` for a 163,952-byte binary. Ed25519 verification was not measured here. |
| **Autonomous AI Verification Loop (`axiom verify-loop`, 100K JIT fuzz + Z3 + tests)** | Full closed-loop verification on `v18_transcendence.ax` (Auto-Fix + Tier 0 + Z3 + Tests + 100,019 JIT fuzz execs + Oracle): **`53 ms`** |
| **Full `v18_transcendence.ax` Showcase in Zero-LLVM `MAP_JIT`** | **`0.535 ms` compile** (3.44× faster in v1.9! 861 insns, ZERO LLVM/clang/ld!) running `comptime`, `trait`/`impl`, `match` guards, O(1) `arena`, Metal 3 `Tensor.matmul`, GGUF v3, `KvCache`, `half4` Q4_0 & `f"..."` |
| **In-Process `--jit` Concolic Fuzzer (`axiom fuzz --iters 5000000`)** | **5,000,144 iterations in `21.43 ms`** = **`233.3 MILLION execs/sec`** (zero-disk ARM64 `MAP_JIT`, auto delta-shrinking + regression test gen!) |
| **Native Zero-Dependency POSIX Socket HTTP/1.1 Loopback** | 50 full TCP+HTTP/1.1 round-trips in **`5.749 ms`** (**`115 µs`/req = `8,697 req/s`** sequential loopback, Zero-Trust `Tainted<str>`!) |
| **Full `v17_omnipotence.ax` Showcase in Zero-LLVM `MAP_JIT`** | **`0.299 ms` (`299 µs`) compile** (458 insns, ZERO LLVM/clang/ld!) running `comptime`, `trait`/`impl`, `Vec<f64>`, `Map<str,u64>`, `Channel`/`spawn`, POSIX `Http`, Autograd SGD & Metal 3 Q4_0! |
| **Sub-Millisecond Direct ARM64 & Linux x86_64 ELF64 Compile** | ARM64 Mach-O: **`0.124 ms`** (**1,156× faster than `clang -O3`**) \| Direct Linux x86_64 ELF64 (`--target x86_64-fast`): **`0.449 ms`**, `3,450 B` static ELF64 (ZERO LLVM/gcc/ld/libc!) |
| **Zero-LLVM `MAP_JIT` Full App (`v16_singularity.ax`: Refinements + `Vec` + 3 Closures + `Json`/`Str` + Metal 3 GPU)** | **`0.236 ms` (`236 µs`) compile** (340 insns, ZERO LLVM/clang/ld/disk I/O!) \| Pure scalar `v14_zero_latency_jit.ax`: **`1.58 µs`** run! |
| **Apple M5 Max Metal 3 `simdgroup_half8x8` FlashAttention-2 ($D=64, O(N)$ DRAM)** | `N=2048`: **`0.523 ms`** (**2.05 TFLOPS**) \| `N=4096`: **`0.878–1.150 ms`** (**3.74–4.89 TFLOPS**, 3.5× faster than v1.5!) |
| **Apple M5 Max Single-CB Full Transformer Block (`Gpu.transformer_block_f16`)** | `N=2048`: **`0.193 ms`** (**5.55 TFLOPS**) \| `N=4096`: **`0.738 ms`** (**5.82 TFLOPS**, sub-ms full 4K Transformer layer!) |
| **Dual-column maps** (`Table.gpu_apply2`) | The historical 2.76 ms result for 10M rows predates first-fault checking. Use [the crossover benchmark](bench/performance/README.md) to measure the current implementation. |
| **Zero-Data-Race GCD `par_for` vs Sequential `for` (10M rows)** | `135.27 ms` → **`23.83 ms`** (**5.68× speedup**, bit-exact identical, ZERO `Arc<Mutex<T>>`, 0 ms Tier 0 race proof!) |
| **Zero-GC Arena `Vec` (1M + NEON `sum`) + `Map` (100K set/get)** | **`11.19 ms`** end-to-end native execution (zero GC pauses, zero lifetime annotations) |
| **Apple M5 Max Metal 3 Single-CB `Gpu.softmax` (4.19M fp32)** | **`0.430 ms`** (**78.0 GB/s**) |
| **Self-Hosted 3-Target Direct Codegen (`axiomc_self`: ZERO Rust/LLVM/Clang!)** | Wasm 1.0: **`2.91 ms`** (205 B) \| ARM64 Mach-O: **`3.52–5.03 ms`** \| Linux x86_64 ELF64 (`--x86_64`): **`3.84 ms`** (**869 B** static ELF64!) |
| **Self-Hosting 4,134-LOC Compilation (`axiomc_stage1` + `FnHash`)** | **`11.57 ms`** warm (24,947 tokens + 4/4 Z3 proofs + 589.3 KB IR = **357,303 LOC/s**, **100.3× faster** than v1.1!) |
| **Z3-Verified $O(\log n)$ Matrix Fast-Pow (`fib_mod(1e9, 1e9+7)`)** | **`1 µs`** (exact `21` — **1,500,000× faster** than $O(n)$ C loop, ZERO recursion/cache!) |
| **Z3-Proven $O(n^2) \to O(1)$, Quadratic & Step-`s` Loops** | `sum_billion(1e9)`, `step3_sum(1e6)`, `sum_squares(1000)`, & `nested_tri(10000)` all collapse to **`< 1 µs`** |
| **Auto Unannotated Pure Tree Recursion (`trib(40)` WITHOUT `@memo`)** | Tier 0 purity auto-promotes to lock-free L1 cache: **`2 µs`** (`7046319384`) |
| **Apple M5 Max Metal 3 Single-Pass Fused `Gpu.matmul_f16_relu`** | `2048×2048`: **`1.282 ms`** (**13.40 TFLOPS** end-to-end!) \| `4096×4096`: **`11.14 ms`** (**12.34 TFLOPS** sustained end-to-end incl. ReLU + `simd_sum`!) |
| **Apple M5 Max Metal 3 L2-Swizzled FP16 GEMM (`Gpu.matmul_f16`)** | `4096×4096` (`137.44 GFLOP`): **`9.02 ms`** (**15.23 TFLOPS** pure GEMM!) \| `Gpu.matmul_f32` `2048×2048`: **`4.39 ms`** (**3.92 TFLOPS**) |
| **Plain `for i in 0..Ledger.len()` Auto-GPU Offload + Fusion (10M rows)** | 2 plain `for` loops auto-fused into **1 Metal GPU pass**, `MTLBinaryArchive` cuts cold start **3.3×** (`114 ms` → `34.7 ms`, warm **`2.44 ms`**!) |
| **Multi-Core Z3 Daemon Pool + Full Test Suite** | Parallel `std::thread::scope` + `RwLock` SHA-256 + disk theorem cache: all **63 tests in `~3.2 s`** |
| **AI Transactional Closed-Loop (`axiom patch`)** | Buggy patch rolled back by Z3 → fixed patch proven in **2 rounds / 20 ms** (`axioms_preserved: true`) |
| **CSG Context Token Compression (`axiom slice`)** | 32-fn codebase `~1606` → `~176` tokens (**9.1× compression, 89% saved**) |
| **Incremental Early Cutoff (`--incremental`)** | Cold `423 ms` (32 Z3 runs) → callee body-only edit **`12.3 ms`** (1 Z3 run, **34.5× faster**) → warm **`0.24 ms`** (**1756× faster**) |
| **E-Graph Fused 3-Stage Pipeline + `map_reduce_sum` (10M rows, warm GPU)** | 4 ops fused into **1 single Metal GPU pass**: **`2.44 ms`** (`0.244 ns/row`, **246,000×** faster than interpreter!) |
| **Custom Z3-Proven `@gpu fn` → Metal Shader (10M rows, warm GPU)** | `risk_boost` compiled to MSL on Apple M5 Max: **`1.55 ms`** (`0.155 ns/row`, **>103 GB/s**, **387,000×** vs interpreter!) |
| **Fixed-Point Self-Hosting Compiler (`axiom bootstrap`, v1.8 modernized)** | `stage2.ll == stage3.ll` **100% bit-for-bit identical** (22 SoA tables, 113 fns, 32,008 tokens, 748.7 KB IR in `1,557 ms`, self-proves 4/4 Z3 contracts + compiles `comptime`/`trait`/`Vec`/`Map`!) |
| **Stage-2 Direct Binary Codegen (ZERO LLVM/Clang!)** | Wasm 1.0: **`2.91 ms`** (205 B) \| Compare-Branch-Fused ARM64 Mach-O: 5-insn inner loop (`CMP + B.cond`), **`3.52–5.03 ms`** compile |
| **Full-Stack Billing Audit Surface (`axiom compare`)** | Rust+SQL+TS `107 LOC` / TS+SQL `76 LOC` → Axiom **`29 LOC` Spec-Only** + **187B `client.wasm`** |

---

## Quick Start

### Prerequisites
- Rust toolchain (`rustc` / `cargo`)
- `z3` (for Tier 1 formal verification)
- `clang` (for LLVM native compilation)
- `libsqlite3` (for `durable table` ACID persistence)
- `node` (for Wasm integration tests & `client_bridge.mjs`)

### Commands

```bash
# Run all 96 tests (SSA-Direct Register Spilling + IEEE-754 f64 + 4× Loop Unrolling on ARM64/x86_64, 200-Program Zero-Miscompilation Differential Fuzzer, pub/priv Module Visibility + Multi-Package axiom.toml Deps, First-Class Capturing Closures, kqueue/epoll Non-Blocking Async HTTP Reactor, Production Str/Time Stdlib, AXDBG01 Source-Line Debug Maps, CSG Incremental Multi-Core JIT + axiomd, AutoPatch/RepoMap/Superopt, Real OS Pthread Concurrent Ownership, 355.7 GB/s Metal 3 Q4_0 & Fixed-Point Self-Hosting Bootstrap!)
cargo test -- --nocapture

# Run v3.1 Ironclad SSA & Production Foundation showcase (`diff-fuzz`, `kqueue`/`epoll` async HTTP, spilling, f64 4× unroll, capturing closures, `AXDBG01` debug map!)
cargo run --release -- run examples/v31_ironclad_production.ax --jit
cargo run --release -- diff-fuzz --seeds 500
cargo run --release -- build examples/bootstrap_target.ax --fast --debug -o /tmp/target_dbg
cargo run --release -- inspect-debug /tmp/target_dbg --pc 0x1008

# Run v3.0 Apex Singularity showcase (`superopt`, `repo-map`, resident `axiomd` daemon, SSA-Direct 4× Unrolled `--jit`, LLVM Native!)
cargo run --release -- run examples/v30_apex_singularity.ax --jit
cargo run --release -- superopt examples/v30_apex_singularity.ax
cargo run --release -- repo-map examples/
cargo run --release -- daemon --socket /tmp/axiomd.sock

# Run v2.2 SSA IR & Concurrent Ownership Singularity showcase (`--emit-ssa`, real OS pthreads in Zero-LLVM `--jit`, LLVM Native, AI Performance Oracle!)
cargo run --release -- build examples/v22_ssa_concurrent_ownership.ax --emit-ssa
cargo run --release -- explain examples/v22_ssa_concurrent_ownership.ax
cargo run --release -- run examples/v22_ssa_concurrent_ownership.ax --jit
cargo run --release -- build examples/v22_ssa_concurrent_ownership.ax -o /tmp/v22_ssa_concurrent --run

# Run v2.1 Ownership & Generics Singularity showcase (Trait-Bounded fn<T: Area + Scale> + Generic impl<T> Option<T>/Result<T,E> + Zero-Copy Cross-Fn MVS `take` Moves + Nested-Struct Cross-Fn SoA Vec<Particle>)
cargo run --release -- run examples/v21_ownership_generics.ax --jit
cargo run --release -- build examples/v21_ownership_generics.ax -o /tmp/v21_ownership --run

# Run v2.0 Foundation Singularity showcase (Zero-Leak Auto-Drop + Pair<A,B>/Option<T>/Result<T,E> + SoA Vec<Point> + Dynamic HttpRouter.route_fn + Native Q4_0 GGUF KV + BPE Tokenizer)
cargo run --release -- run examples/v20_foundation_singularity.ax --jit
cargo run --release -- build examples/v20_foundation_singularity.ax -o /tmp/v20_foundation --run

# Run v1.9 Apex Singularity showcase (Multi-Tensor GGUF + Q4_0 matmul_q4 + RoPE + SiLU + Argmax + [a,b,c] + NEON SIMD + Z3 Termination + Parameterized HttpRouter)
cargo run --release -- test examples/v19_apex_singularity.ax
cargo run --release -- run examples/v19_apex_singularity.ax --jit
cargo run --release -- ship examples/v19_apex_singularity.ax -o /tmp/v19_apex_certified
cargo run --release -- verify-bin /tmp/v19_apex_certified --integrity-only
cargo run --release -- impact examples/ countdown_sum

# Self-certified Proof-Carrying binary emitted directly by the self-hosted compiler (ZERO Rust, ZERO LLVM!)
cargo run --release -- build bootstrap/axiomc_self.ax -o /tmp/axiomc_self
/tmp/axiomc_self --arm64-cert examples/bootstrap_target.ax /tmp/self_cert_bin
cargo run --release -- verify-bin /tmp/self_cert_bin --integrity-only

# Run v1.8 Transcendence showcase (comptime + traits + match guards + O(1) arena + Metal 3 Tensor.matmul + GGUF v3 + KvCache + 355 GB/s half4 Q4_0 + f"...")
cargo run --release -- test examples/v18_transcendence.ax
cargo run --release -- run examples/v18_transcendence.ax --jit
cargo run --release -- build examples/v18_transcendence.ax --cert -o /tmp/v18_transcendence --run
cargo run --release -- verify-bin /tmp/v18_transcendence --integrity-only
cargo run --release -- verify-loop examples/v18_transcendence.ax --iters 100000

# Run v1.7 Omnipotence full showcase (comptime + trait/impl + Vec<f64>/Map<str,u64> + Channel/spawn + POSIX Http + Tensor Autograd + Metal 3 Q4_0!)
cargo run --release -- test examples/v17_omnipotence.ax
cargo run --release -- run examples/v17_omnipotence.ax --jit
cargo run --release -- build examples/v17_omnipotence.ax -o /tmp/v17_omnipotence --run

# In-process --jit million-exec/s concolic fuzzer (233M execs/s!) & Zero-Trust C Header Bindgen
cargo run --release -- fuzz path/to/module.ax --iters 1000000
cargo run --release -- bindgen path/to/header.h -o bindings.ax

# Run v1.6 Singularity showcase directly via ZERO-LLVM in-process JIT (`0.236 ms` compile with Vec + Closures + Json + Metal 3 GPU!)
# This example needs the interpreter for a multi-path refinement call.
cargo run --release -- run examples/v16_singularity.ax

# Axiom Lock PR Gate (`axiom audit-diff`: verify 0 axiom/capability/proof regressions), Z3 Equivalence Diff (`axiom diff-verify`) & Spec Synthesis (`axiom synth`)
cargo run --release -- audit-diff old.ax new.ax --json
cargo run --release -- diff-verify old.ax new.ax
cargo run --release -- synth spec_only.ax

# Self-hosted compiler emitting standalone 64-bit Linux x86_64 ELF64 (869 B, ZERO Rust/LLVM/gcc/ld!)
cargo run --release -- build bootstrap/axiomc_self.ax -o /tmp/axiomc_self
/tmp/axiomc_self --x86_64 examples/bootstrap_target.ax /tmp/target_x64.elf

# Build & run v1.5 Apex Domination showcase (`par_for`/`parallel` + Arena `Vec`/`Map` + Metal 3 FlashAttention-2 & Softmax!)
cargo run --release -- test examples/v15_apex_domination.ax
cargo run --release -- build examples/v15_apex_domination.ax -o /tmp/v15_apex --run

# Zero-disk in-process JIT (Apple Silicon MAP_JIT / Linux x86_64 mmap) & direct static Linux x86_64 ELF64!
cargo run --release -- run examples/v14_zero_latency_jit.ax --jit
cargo run --release -- build examples/v13_ai_mach1000.ax --target x86_64-fast -o /tmp/v13_linux_x64.elf

# AI Cross-Language Migrator (Python/Go/Rust/Blood -> verified Axiom) & Effect-Sandboxed Package Audit (`axiom.toml`)
cargo run --release -- migrate path/to/legacy.py --from auto
cargo run --release -- pkg path/to/project_dir

# Inspect AI Performance Oracle & Zero-Redundancy Context Pack (>8x token savings!)
cargo run --release -- explain examples/v13_ai_mach1000.ax
cargo run --release -- context-pack bootstrap/axiomc_self.ax

# Compile & run v1.3 AI-Native Mach-1000 showcase via `--fast` (ZERO LLVM/clang/ld/codesign/printf!)
cargo run --release -- test examples/v13_ai_mach1000.ax
cargo run --release -- build examples/v13_ai_mach1000.ax --fast -o /tmp/v13_ai_mach1000 --run

# Compile directly to signed Apple Silicon ARM64 Mach-O in < 0.3 ms (ZERO LLVM/clang/ld/codesign!)
cargo run --release -- build examples/bootstrap_target.ax --fast -o /tmp/target_fast --run

# Run & build v1.1 HyperSpeed showcase (`@memo fib(80)`, O(1) 1B loop, Metal FP16 12.2 TFLOPS GEMM!)
cargo run --release -- test examples/v11_hyperspeed.ax
cargo run --release -- build examples/v11_hyperspeed.ax -o /tmp/v11_hyperspeed --run

# Run built-in unified test runner (Tier 0 + Z3 proofs + all `test "..."` blocks)
cargo run --release -- test examples/v10_showcase.ax

# Compile & run v1.0 full showcase (zero-cost effects + generics + enum + Metal simdgroup GEMM!)
cargo run --release -- build examples/v10_showcase.ax -o /tmp/v10_showcase --run

# Start native IDE Language Server (VS Code / Cursor / Neovim inline Z3 CodeLens & Auto-Fix)
cargo run --release -- lsp

# Run 1-command Stage-0 -> Stage-1 -> Stage-2 == Stage-3 fixed-point bootstrap (with self-hosted Z3 proofs!)
cargo run --release -- bootstrap

# Build self-hosted compiler and emit Wasm 1.0 & native ARM64 Mach-O directly (ZERO clang / ZERO LLVM!)
cargo run --release -- build bootstrap/axiomc_self.ax -o /tmp/axiomc_self
/tmp/axiomc_self --wasm examples/bootstrap_multifile/app_main.ax /tmp/app.wasm
/tmp/axiomc_self --arm64 examples/bootstrap_target.ax /tmp/target_arm64 && /tmp/target_arm64

# Automatically infer & Z3-prove loop invariants from ZERO hand-written annotations
cargo run --release -- fix examples/auto_invariant_loop.ax

# Catch & shrink a distributed duplicate-packet bug to 2 steps, then verify the idempotent fix
cargo run --release -- cluster-sim examples/distributed_buggy.ax
cargo run --release -- cluster-sim examples/distributed_idempotent.ax

# Compile & run Z3-proven custom `@gpu fn` -> Apple Metal Shader + E-Graph fused map-reduce
cargo run --release -- build examples/gpu_custom_shader.ax -o /tmp/axiom_gpu_shader --run

# Mathematically prove a `while` loop for all inputs via Z3 inductive loop invariants
cargo run --release -- check examples/inductive_loop_proof.ax

# Compile & run Zero-Trust FFI (`extern fn labs` -> Tainted<i64> -> sanitize -> libc)
cargo run --release -- build examples/zero_trust_ffi.ax -o /tmp/axiom_ffi --run

# 1-command auto-repair & Z3 hole synthesis
cargo run --release -- fix examples/autofix_messy_draft.ax

# Launch zero-config interactive Web Studio (http://127.0.0.1:8080)
cargo run --release -- studio --port 8080

# Compile & run 10,000,000 rows on Apple Silicon Metal GPU + 16-way parallel SIMD
cargo run --release -- build examples/silicon_10m_gpu.ax -o /tmp/axiom_10m_gpu --run

# Multi-file interprocedural Z3 check with persistent incremental cache
cargo run --release -- check examples/workspace_escrow/escrow.ax --incremental

# Split full-stack .ax into server.ax + client.wasm + schema.sql + rpc_manifest.json + client_bridge.mjs
cargo run --release -- split examples/billing_fullstack.ax -o /tmp/dist_billing

# Run live SQLite-backed HTTP/RPC server
cargo run --release -- serve examples/billing_fullstack.ax --port 8787 --db /tmp/billing.db

# Run performance & cross-language comparison benchmarks
cargo run --release -- bench
cargo run --release -- compare

# Start native MCP JSON-RPC 2.0 server (`axiom_check`, `axiom_fix`, `axiom_slice`, `axiom_patch`, `axiom_sim`, `axiom_audit`)
cargo run --release -- mcp
```
