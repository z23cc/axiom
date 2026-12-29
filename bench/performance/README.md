# Compiler and runtime comparisons

Run from the repository root on a native JIT host with Python 3, Rust, Clang and Z3 installed. Use two release builds on the same machine. To compare the current checkout against the pre-optimization revision, build the baseline outside the working tree.

```sh
baseline=$(mktemp -d)
git archive ab2295f | tar -x -C "$baseline"
(cd "$baseline" && cargo build --locked --release)
cargo build --locked --release
python3 bench/performance/compare.py "$baseline/target/release/axiom" \
    target/release/axiom --runs 11 > samples.csv
```

The script alternates the two binaries after one warm-up per case and prints medians to stderr. CSV rows contain individual measurements. Compare on an idle machine. Process startup and OS scheduling can dominate small cases.

| Mode | What it measures |
|---|---|
| cold | A fresh temporary directory for each JIT invocation. The script checks that there are zero machine-code cache hits. OS filesystem caches remain warm. |
| warm | Separate CLI invocations reusing the same temporary directory for each compiler. The CLI reports JIT compilation and execution independently. |
| check | An incremental check of 152 files with 150 imports of one shared dependency. The test requires all 251 function results to be cached after warm-up. |
| build | End-to-end compilation of the self-hosted compiler, including Clang and linking. Each resulting executable then emits LLVM IR for the same source. The script compares the two outputs byte for byte. |
| aot | An already compiled standalone program. Wall time includes process startup, but excludes compilation. RSS covers only the executable. |

The last four CSV columns are wall time in milliseconds, peak resident memory in MiB, JIT compilation time in milliseconds and JIT execution time in milliseconds. For JIT runs, RSS includes the compiler. RSS for a build is for the Axiom process itself and excludes child processes. Compare runs of the same mode.

## Workloads and limits

- `many` calls 500 functions in one long basic block. `chain` exercises purity analysis along a 1,000-call chain. These synthetic cases expose repeated work in compiler passes.
- `v32`, `ledger` and `self` run the systems example, the million-row SoA ledger and the bootstrap compiler from this checkout.
- `arena` creates 32 vectors of 250,000 entries each. The compiler can reserve once for simple fixed-count fills. `reserve` grows one vector in 157 steps. Arena tail growth only works in place while no other allocation intervenes and the slab has enough room.
- `multi_fill` fills two vectors together over a range with a nonzero starting index. The two allocations alternate during growth unless the compiler reserves their final capacities.
- `reduction` adds 256 different vector prefixes into a checksum. Each checked unsigned reduction starts at 7. The lengths include all tails of the eight-element SIMD kernel.
- `sparse` reserves four million Map entries and inserts 128. Skipping writes to unused pages reduces RSS but does not reduce the virtual address reservation. `threshold` updates an existing key at the 7/8 load limit. `dense` writes 750,000 keys with capacity reserved.

Allocation counters can change with storage reuse. Map iteration order can change when the table rehashes at different times. Native Vec and Map capacity overflow and allocation failures now report a panic with exit code 102.


The `dynamic_fill` AOT case takes a runtime bound and pushes one value per step of three, starting at seven. Check RSS and results around capacity cutoffs. The `checked_map` cold and warm JIT cases add two vectors over 1,024 different prefixes. Each prefix exercises the checked map kernel, including the scalar tail.
