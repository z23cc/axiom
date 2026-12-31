# Compiler and runtime comparisons

Run from the repository root on a native JIT host with Python 3, Rust, Clang and Z3 installed. Use two release builds on the same machine. Build the baseline outside the working tree. The default is the revision immediately before runtime starts were supported. Set `BASELINE_REV=ab2295f` for the earlier comparison that includes literal starts and dynamic upper bounds.

```sh
baseline=$(mktemp -d)
git archive "${BASELINE_REV:-4ca3c4a}" | tar -x -C "$baseline"
(cd "$baseline" && cargo build --locked --release)
cargo build --locked --release
python3 bench/performance/compare.py "$baseline/target/release/axiom" \
    target/release/axiom --runs 25 > samples.csv
```

The script alternates the two binaries after one warm-up per case and prints P50/P95 to stderr for each populated measurement column. P50 is the median and P95 is the nearest-rank percentile. Use at least 20 runs for tail measurements. Repeat `--case NAME` to select workloads. The bootstrap comparison runs when `self` is included. CSV rows contain individual measurements. Compare on an idle machine. Process startup and OS scheduling can dominate small cases.

| Mode | What it measures |
|---|---|
| cold | A fresh temporary directory for each JIT invocation. The script checks that there are zero machine-code cache hits. OS filesystem caches remain warm. |
| warm | Separate CLI invocations reusing the same temporary directory for each compiler. The CLI reports JIT compilation and execution independently. |
| check | An incremental check of 152 files with 150 imports of one shared dependency. The test requires all 251 function results to be cached after warm-up. |
| build | End-to-end compilation of the self-hosted compiler, including Clang and linking. Each resulting executable then emits LLVM IR for the same source. The script compares the two outputs byte for byte. |
| aot | An already compiled standalone program. Wall time includes process startup, but excludes compilation. RSS covers only the executable. |

The last four CSV columns are wall time in milliseconds, peak resident memory in MiB, JIT compilation time in milliseconds and JIT execution time in milliseconds. For JIT runs, RSS includes the compiler. RSS for a build is for the Axiom process itself and excludes child processes. Compare runs of the same mode.

## Workloads and limits

The ARM64 and x86-64 native backends can fuse two same-index `Vec<u64>`
reads with a bitwise XOR, AND, OR or non-trapping addition or subtraction,
then reduce by addition, subtraction or XOR. The checked sum and difference
preserve overflow checks before any later out-of-bounds read. Offset reads
and potentially trapping maps stay on the scalar path.

For native byte-loop recognition, [the executable examples](../../tests/byte_loop_idioms.rs)
show the accepted CRC32, CRC32C and padded Base64 encoder loops. These
patterns take one read-only `Vec<u8>` and cover the whole function. Changing
the alphabet, padding, polynomial or observable effects can prevent a match.
Run `cargo test --test optimization -- byte_loop_idioms::` to check both the generated calls
and the native output for complete groups and tails.

- `many` calls 500 functions in one long basic block. `chain` exercises purity analysis along a 1,000-call chain. These synthetic cases expose repeated work in compiler passes.
- `v32`, `ledger` and `self` run the systems example, the million-row SoA ledger and the bootstrap compiler from this checkout.
- `arena` creates 32 vectors of 250,000 entries each. The compiler can reserve once for simple fixed-count fills. `reserve` grows one vector in 157 steps. Arena tail growth only works in place while no other allocation intervenes and the slab has enough room.
- `multi_fill` fills two vectors together over a range with a nonzero starting index. The two allocations alternate during growth unless the compiler reserves their final capacities.
- `reduction` adds 256 different vector prefixes into a checksum. Each checked unsigned reduction starts at 7. The lengths include all tails of the eight-element SIMD kernel.
- `xor_sum` sums the pairwise XOR of two vectors over 1,024 shrinking prefixes. Run `axiom build bench/performance/xor_sum.ax --fast -o /tmp/xor-sum && /tmp/xor-sum` to check the fast backend separately. The expected checksum is `28006062988800`.
- `mod_fill` fills and sums 500 local vectors of a million elements using a fixed divisor and a different starting value in each round.
- `repeat_sum` sums an unchanged million-element vector 500 times. The result must match the sum of all 500 reductions.
- `sort_keys` sorts two million pseudorandom 32-bit keys stored in unsigned 64-bit slots and reads the upper median.
- `stride_sum` sums every third element with 1,500 different starting offsets and a live vector length guard.
- `conditional_push` appends three of every four integers to a growing vector and sums its elements.
- `affine` filters 200,003 elements and sums a wrapping affine map with a different seed each pass.
- `channel` uses four producers and one consumer. The sum checks the result, but does not verify delivery of each individual message.
- `map_reads` alternates hits and misses over 50,000 keys. `scan` searches a buffer for delimiters and parses 400,000 decimal fields.
- `sparse` reserves four million Map entries and inserts 128. Skipping writes to unused pages reduces RSS but does not reduce the virtual address reservation. `threshold` updates an existing key at the 7/8 load limit. `dense` writes 750,000 keys with capacity reserved.

Allocation counters can change with storage reuse. Map iteration order can change when the table rehashes at different times. Native Vec and Map capacity overflow and allocation failures now report a panic with exit code 102.

## Targeted vector comparisons

```sh
python3 bench/performance/compare.py "$baseline/target/release/axiom" target/release/axiom \
    --runs 25 --case window --case dynamic_fill --case vector_loops \
    --case checked_map --case v32 > vectors.csv
```

- `window` receives both endpoints at runtime. `dynamic_fill` has the same upper bound and a literal start. Both append the same 524,331 values from 7 up to 1,572,999 in steps of three. Each executable must return 412387904493. Use `4ca3c4a` as the baseline to isolate support for runtime starts.
- `vector_loops` compiles 100 functions with indexed input and preallocated output in the same loop. `checked_map` adds two vectors over 1,024 prefixes and exercises the checked map kernel and scalar tails. `v32` supplies a mixed workload. Warm runs reuse a cache directory. Functions with runtime dependencies may still be recompiled.

## Custom Metal dispatch

```sh
gpu_dir=$(mktemp -d)
target/release/axiom build bench/performance/gpu_dispatch.ax --no-cache -o "$gpu_dir/dispatch"
for n in 65535 65536 65537 262143 262144 1000000; do
    for device in cpu auto metal; do
        for threads in 64 128 256; do
            AXIOM_GPU_TRACE=1 AXIOM_GPU_DEVICE="$device" AXIOM_GPU_THREADS="$threads" \
                "$gpu_dir/dispatch" "$n"
        done
    done
done
```

The expected sum is `3*n*(n+1)/2 + 12*n`. Each process runs a single-column kernel followed by two invocations of the same dual-column kernel. Group completed Metal records by actual thread count and cache hit or miss. On macOS, `pipeline_ns` includes cache lock time and any required compilation. `dispatch_ns` is elapsed host time from commit through completion. It excludes encoding and buffer creation. `init_ns` covers device initialization, which falls on the first Metal call in a process. CPU records describe fallback and do not time the CPU loop. Check the device field even when requesting Metal.

To compare CPU, automatic, opt-in `measured` and forced Metal dispatch:

```sh
python3 bench/performance/gpu_crossover.py target/release/axiom > gpu.json
```

The script alternates the modes across processes and runs a bitwise select kernel, short one-column and two-column arithmetic kernels, a longer loop-free kernel and a loop. It times whole calls inside the program, so CPU and Metal are comparable. `first_us` is the first call in a process and `warm_us` is the median of later calls. `device` is what actually ran, so a machine without Metal reports `cpu` for every mode. The script fails if any checksum differs between modes. Kernels here never overflow, so Metal completes every row. All of them except `select` use checked arithmetic, and their Metal times include the extra pass that looks for a faulting row.

`crossover_rows` reports the smallest tested size where forced Metal beats forced CPU at that size and every larger tested size. At least two distinct winning sizes are required. Specify each row count once and use `--runs` for repeats. A tie, fallback or missing device measurement interrupts the sequence. A null result means the measurements do not establish a threshold. Compare `first` for a single call, `warm` for steady state and `batch` for the estimated cost of one first call plus `--calls` minus one warm calls. These measurements do not change runtime settings.

Each kernel has a fixed row limit, 65,536 by default. `AXIOM_GPU_DEVICE=measured` uses 262,144 for loop-free kernels with at most two arithmetic operators. On a warm M5 Max the CPU was two to four times faster at 65,536 rows and the devices were close near 262,144. The two-column kernel crossed slightly earlier. A program that makes a single call also pays about 30 ms of Metal startup, so for short kernels compare `first_us` and set `AXIOM_GPU_DEVICE=cpu` where that is faster.

## Cross-language arena

Use two release binaries with the same arena harness. Older builds that print
`ARENA` lines before the report must first receive the harness fix. Each build
gets a separate cache and one warm-up. The script alternates execution order,
checks the seven workloads across all detected engines and compares Axiom
compilation and execution P50/P95. Use at least 20 pairs to interpret P95.

```sh
python3 bench/performance/arena.py "$baseline/target/release/axiom" target/release/axiom \
    --runs 20 --max-regression-pct 10 > arena.json
```

The optional threshold requires at least five pairs. Exit status 1 indicates
an execution median over the allowed regression or a zero baseline median.
Compilation times are reported separately. Omit the threshold for exploratory runs.

## Paired regression gate

Both scripts accept `--gate advisory` and `--gate enforce`. Without either flag
or a report, their existing output and exit codes stay the same. For example,
use these commands on an idle host with the two builds prepared above.

```sh
python3 bench/performance/compare.py "$baseline/target/release/axiom" target/release/axiom \
    --case many --case vector_loops --case checked_map --case affine \
    --case channel --case map_reads --case scan --runs 101 \
    --gate enforce --report compile.json > compile.csv
python3 bench/performance/arena.py "$baseline/target/release/axiom" target/release/axiom \
    --runs 31 --gate advisory --report paired.json > arena.json
```

The JSON report keeps each series of [baseline, candidate] pairs in trial
order. Positive percentages mean higher costs. The estimate compares the
two medians or the two nearest-rank P95s. The 95% interval uses 2,000
deterministic bootstrap resamples of complete pairs. For example, a P50
increase from 10 to 11 ms is 10%. Each interval describes one metric on
this machine. It does not correct for correlated trials or multiple tests.

| Cost | P50 warning | P50 failure |
|---|---:|---:|
| Execution | 3% | 5% |
| Compilation or check | 5% | 10% |
| Warm JIT compilation | 3% | 8% |
| Peak RSS | 5% | 10% |

P95 uses 8% and 15% for every metric. Warnings require the estimate to
exceed the warning level. Failures require both the estimate and the lower
confidence limit to exceed the failure level. P50 needs 21 pairs, P95 needs
101. Below either minimum the corresponding status is `insufficient` and
does not affect the verdict. Enforcement requires at least 21 pairs and exits
1 for any confirmed failure. Advisory runs still fail on invalid measurements,
including zero baseline values, and on incorrect program results.
`--report` alone selects advisory mode. The older `--max-regression-pct`
threshold in `arena.py` remains an independent check.

The arena gates both Axiom timings. The compiler comparison gates RSS,
AOT wall time, build/check time and JIT compilation time. It also gates JIT
execution on `affine`, `channel`, `map_reads`, `scan`, `checked_map`, `reduction`, `arena`, `dense`, `threshold`
and `multi_fill`. Very short compiler fixtures only report execution in
the raw CSV. Pull requests run an advisory Linux subset against the merge
commit's first parent. Manual workflow runs use 101 pairs against the first
parent and allow enforcement. Inspect the uploaded samples and repeat a
flagged comparison on a quiet machine before attributing it to a change.

## Concurrent semantic commits

On Unix, run a fresh local server with 2 to 32 clients. Each round stages
one draft per connection at the same revision, then submits the commits
concurrently. The first batch edits separate functions in one module.
The second targets a single function with different proposed values.
The driver checks every published revision and the exact final source
after each batch. A shared target must produce one winner and a conflict
for every other writer.

```sh
cargo build --locked --release
python3 -B bench/performance/sessions.py target/release/axiom --clients 10 --rounds 20
```

Each JSON line reports batch wall time and individual request durations in
milliseconds, including client scheduling for the batch and socket I/O for
each request. Startup, draft validation and final checks are outside the
timed interval. The first batch includes thread pool startup. These small
functions have no contracts. Use this to measure replay under contention.
It cannot predict real project conflict rates or proof costs.

### Fixed collaboration tasks

Run `python3 bench/performance/agent_tasks.py target/release/axiom` from the
repository root. Three JSON lines report adjacent, competing and independent
edits to the RESP example. Each compares Git's three-way file merge with two
private drafts on one base and checks the resulting bytes. Git receives
prepared texts. The sessions measurement also includes process startup,
loading, checking, drafting and publishing. Do not divide these timings to
estimate speedups or infer a conflict rate from the selected cases.

On Unix, add `--escrow` to execute the trusted escrow example. One draft
introduces a fee assertion while another changes the fee to zero. The
assertion must publish, then the combined test must fail and the incorrect
fee must stay unpublished. These deterministic tasks do not invoke a model
or measure agent token cost.

### Concurrent MCP publication

On Unix, run `python3 bench/performance/mcp_collaboration.py target/debug/axiom --clients 10`.
Use 2 to 32 clients. Each starts a separate stdio bridge to a temporary
persistent server with mandatory tests. By default the driver adds entry functions serially.

Pass `--parallel-functions` to stage one independent `add_fn` per client on
revision zero and publish them once each without a parent guard. Each
function must get a unique revision, and the driver checks that version
against `changes`, `history` and the subsequent symbol read. The driver
times only concurrent publication for `function_publish_ms`. The selected
`--mode`, `publish_ms` and `stale_retries` refer to the following test phase.

```sh
python3 bench/performance/mcp_collaboration.py target/debug/axiom --clients 32 --parallel-functions --declarations --mode automatic
```

Each client observes its own function and prepares a unique test.
The timed interval includes publishing, stale retries and mandatory tests.

- `--mode guarded` (default) previews against a common parent before timing
  and races conditional commits with receipts.
- `--mode coordinated` takes turns previewing and committing with receipts
  inside the timed interval.
- `--mode automatic` sends concurrent unguarded commits without previews
  or receipts. The server chooses and tests each combined candidate.

Add `--declarations` to use `patch` with `kind: "add_test"` through the
Python bridge. After timing, the driver checks each test's returned
publication revision against both `changes` and `history`. Without that
option the driver uses entry-only `add_test`, which has no version slot.

Compare the same mode across builds. Each run checks the final suite and
reports retries, milliseconds, revision and digest. Order can change the digest.
These scripted clients make no model calls.


## Incremental semantic verification

Run one persistent `axiom sessions` process over stdio with Z3 installed.
Use a release binary for timing. The live test also works with a debug build.

```sh
cargo build --locked --release
AXIOM=target/release/axiom python3 -B -m unittest discover -s bench/performance -p test_session_incremental.py
python3 -B bench/performance/session_incremental.py target/release/axiom --callers 8 --rounds 100 > sessions.jsonl
```

Each round edits a fee calculation and its basis-point rate. The fee contract
bounds the result by the amount. Each of N settlement functions must satisfy
the fee preconditions and prove that the net amount stays within that bound.
The rate helper has no contract. Every edit uses a new body to avoid undo
cache hits. One complete warm-up round is checked and excluded.

| Case | Expected result | Function results reused per patch |
|---|---|---|
| `contracted_fee` | Change the divisor while preserving the contract | N callers and the rate helper |
| `inline_rate` | Change the rate and recheck all callers | Only the fee function |
| `invalid_rate` | A rate above 10,000 violates the call precondition. The draft and head must stay unchanged. | Unavailable on rejection |

For every candidate, the driver runs a separate `axiom check --json --no-cache`
on independently generated source. It checks the exit code, overall verdict
and each function's verification status. It compares the session's acceptance
or rejection with that expectation and checks preview, guarded publication,
revision and exact head source for accepted edits. Any discrepancy fails the
run. The sessions protocol exposes the verdict and hit count, so per-function
proof statuses are checked only on the full run.

Each JSON line contains one case's raw samples, matching full-check count,
total cache hits, hit rate across all N + 2 functions and latency percentiles
in milliseconds. Hits include reused `UNCHECKED` results. Rejections report
`null` cache metrics. Session timings include JSON and pipe I/O. The separate
`full_check` timing includes CLI startup and JSON decoding and excludes writing
the file. Compare like operations across builds. P50 is the median, P95 and
P99 use nearest rank. Use at least 20 rounds for P95 and 100 for P99.

### Two renames sharing the same callers

On Unix, run the driver with a trusted Axiom binary.

```sh
python3 bench/performance/mcp_rename.py target/debug/axiom --callers 32
```

Two MCP clients independently rename different imported functions used
together by 1 to 128 entry functions. Both plans start at revision zero.
Each client stages its proposal and compares the preview with the plan.
Only one guarded commit can succeed on that parent. The client receiving
`stale_head` starts over on revision one and generates new caller bodies
that preserve the winner's edits. The server runs a business test before
each publication.

`plan_and_stage_ms` covers the two initial sessions through preview.
`publish_and_retry_ms` covers the commit race and the losing client's
second attempt including replanning. After timing, the driver checks the
complete entry source, both receipts and both history records. Compare
runs with the same caller count and build profile.

Pass `--add-param` to evolve both signatures as well as rename them. Each
client adds one trailing `offset: u64` parameter to its target. The driver
checks that every caller passes 1 to `subtotal` and 2 to `surcharge` after
replanning. It also checks both final declarations in the imported module.

```sh
python3 bench/performance/mcp_rename.py target/debug/axiom --callers 128 --add-param
```

### Compare parameter migration builds

Build two revisions with the same Cargo profile and save each binary under
a different path. Run from the repository root, for example

```sh
python3 -B bench/performance/session_migration.py /tmp/axiom-before /tmp/axiom-after --rounds 4 --callers 1 32 128
```

The driver alternates binary order each round and starts a fresh session
process per sample. It measures a rename with an extra argument in the
entry module, then in an imported module with qualified caller names.
Each JSON line reports median milliseconds for generating a validated plan
and staging that plan separately. Timings include JSON and stdio. Startup,
opening the workspace, preview and guarded publication are outside both
intervals. The driver verifies the expected caller bodies and compares
plans, staging results, previews, commits, published files and history
across builds and rounds. The generated functions have no contracts or
business tests. These timings measure source edits and session validation,
not solver throughput.

### Compare scalar function rechecks

```sh
python3 -B bench/performance/session_scalar.py /tmp/axiom-before /tmp/axiom-after --functions 256 --rounds 8 --edits 6 --cpu
```

Each pair edits the last function beside unchanged arithmetic functions.
The driver checks the initial program and every candidate with a fresh
`check --no-cache`, compares both JSON reports, and requires a type error for
the invalid addition. In the session it checks the draft after each edit and
the final commit, alternating build order across rounds. Use matching builds.
The accepted and rejected medians measure individual patch requests in ms.
On Unix, `--cpu` adds the median child CPU time in ms for an entire session
including startup, reads and commit, excluding the separate cold checks.
The reported session cache hits count proof reuse, not skipped type checks.

For a single body replacement or a batch of distinct body replacements,
the editor borrows the unlinked tree of the exact draft file. Virtual
files retain the parser's top-level item ranges. A function body starts
at the opening brace and ends at the declaration's final token, leaving
trailing comments untouched. Unchanged files share their ranges across
drafts. The editor parses each replacement block and splices the edits
using the old positions. It parses the resulting file once and compares
the complete program against the original tree with the replacement
blocks substituted by item index. The loader reuses that final tree, so later edits
see the updated positions. The workspace still links from its entry and
checks the candidate before publishing it. Repeated writes to one target
during replay follow the serial path. Text containing `//` or `/*` still
undergoes the full comment comparison, even for markers inside strings.

Use `--functions 1 --bindings 256` to isolate edits at the end of a long
function. The session opens with 256 typed immutable bindings, each using
the preceding value. Every replacement retains that chain and edits only
the final expression. Vary `--bindings` with the surrounding function count
fixed to measure how the cost of a patch grows with the unchanged prefix.

Add `--calls` to put the edited function first, followed by the requested
number of direct callers and one indirect caller. Successful edits alternate
literal widths to shift the positions of the unchanged callers. Each edit
is also checked cold. This measures end-to-end session work, including proof
invalidation when a callee changes.

Combine `--mixed` with either layout to include a struct, a contracted
function and a test. The session checker can reuse unchanged scalar
expressions alongside these declarations. It compares function names in
order and requires stable scalar signatures, including visibility, execution
tier and parameter modes. Non-function items must match exactly.

Use `--blocks` to give each quote function two immutable bindings and an
`if/else` expression. Combine it with `--mixed --calls --cpu` to measure
shifted callers alongside a struct, a contract and a test.

Eligible bodies use read-only `u64`, `i64` and `bool` parameters, integer and
boolean literals, unary and binary operators, and ordinary scalar calls.
A block may bind immutable locals with inferred or primitive scalar types
and must end in a value. The checker compares names, annotations, initializers,
conditions and both branches recursively. A binding enters scope after its
initializer and stays inside its block.

When the body changes, the checker can still reuse a contiguous prefix of
identical top-level immutable bindings annotated with `u64`, `i64` or `bool`.
It rebuilds local bindings and borrow facts at the new source positions
without type-checking those initializers again. The first change, inferred
binding, mutable binding, hole or unsupported statement starts normal
checking for the rest of the body. Nested blocks qualify as parts of
unchanged initializers but do not independently resume a partial check.

Generic functions, contracts, effects and their direct callers still receive
a full body check. Standard library injection, constructor expansion, label
expansion and generic data type specialization bypass reuse. Proof inputs
are recomputed independently.

### Replay nested scalar calls

```sh
python3 -B bench/performance/session_call_graphs.py /tmp/axiom-before /tmp/axiom-after --seeds 32
```

Each seed generates 20 functions with acyclic nested calls and 12 transactions.
Every transaction tries four invalid argument lists or expressions, each
followed by a valid retry. The driver maintains its own expected source,
write set and revision, checks rejection codes, then compares every parsed
reply between builds. Add `--mixed` to route some edits through a wrapper
that calls both a generic identity function and a contracted function.
Add `--blocks` to exercise typed locals, mismatched branch types and references
outside a binding's scope. Both flags can be used together. This is a
correctness check without timing thresholds.

### Compare pattern checks during edits

```sh
python3 -B bench/performance/session_patterns.py /tmp/axiom-before /tmp/axiom-after --functions 128 --rounds 8 --edits 8
```

Each round alternates rejected and accepted changes to one function beside
128 unchanged functions matching an optional value. Each build first checks
every distinct candidate with `check --no-cache`. A rejected edit must produce
`PATTERN_SHADOW` in the cold check and leave the draft unchanged. The driver
alternates binary order and compares patch replies and the final commit.
It reports median milliseconds per patch, including stdio and excluding cold
checks, draft reads and publication. Use the same build profile for both binaries.

Pass `--reports` to time fresh `check --no-cache --json` and `audit --json`
processes for the first rejected and accepted bodies in each round. The driver
checks exit codes and compares the entire parsed JSON for each case across
builds and rounds. The four extra medians (`check_valid`, `check_invalid`,
`audit_valid`, `audit_invalid`) include process startup and output transfer.
They exclude file preparation and JSON parsing in the driver.

### Compare edits and dependency queries

Use two binaries built with the same Cargo profile.

```sh
python3 -B bench/performance/session_graph.py /tmp/axiom-before /tmp/axiom-after --modules 1 32 128 --rounds 6 --edits 8
```

Each process opens a workspace with the requested number of imports. One
draft repeatedly removes and restores a call to an imported function. A
second session checks that its view stays unchanged. The driver alternates
binary order and compares replies across builds and rounds, including
caller lists, proof inputs, preview and published source. Each line reports
median milliseconds per request including JSON and stdio. Startup, opening
the workspace and checking results are outside the measurements. The
generated functions have no contracts, so these timings do not estimate
the cost of solving new proof obligations.

Add `--queries 8` to repeat both `dependents` and `impact` after each edit.
The driver checks all eight replies for equality within each operation.
It reports the first requests as `dependents_first` and `impact`, then pools
the other seven per edit as `dependents_warm` and `impact_warm`. The default
single lookup keeps the `dependents` and `impact` keys.

### Measure live session memory

On Linux or macOS, compare two binaries built with the same Cargo profile.

```sh
python3 -B bench/performance/session_memory.py /tmp/axiom-before /tmp/axiom-after --functions 256 --drafts 16 --rounds 6
```

The driver places the generated functions in the entry file, then repeats
with those functions in one import. Each process opens all drafts on one
base and changes the same entry function to a distinct value in each draft.
It checks every draft and the unchanged head. The JSON lines report median
process RSS in KiB from `ps` after opening the drafts and after editing all
of them. RSS includes the runtime and allocator. These samples measure live
memory at two points. Peak memory may be higher.

Add `--warm-edits 384` to commit a draft with 384 successive body edits
before opening the measured drafts. This seeds the proof cache with older
versions. After sampling RSS, the driver restores the original body in
each draft and checks that all functions hit the cache. The limit of 512
edits allows room for both the edited function and its entry caller.

Use `--edit-import` to edit a small imported module while the large
`prices.ax` import and its sibling's entry caller remain unchanged. This
runs only the `edit_import` case and checks every draft against all three files.

### Single-function edits in fast builds

```sh
python3 bench/performance/build_edit.py "$baseline/target/release/axiom" \
    target/release/axiom --runs 10 > edits.csv
```

Each trial changes a constant in one helper and then rebuilds the same source.
The dense program calls all 512 helpers. The sparse programs call the edited
helper in modules with 2,048 or 8,000 helpers. Each compiler gets its own cache
and output path. The script discards one warm-up pair and alternates compiler
order. It executes every image and checks the result against Python arithmetic
outside the timed build. Compare medians by case, helper count and mode.
A blank hit count means that the target omitted it. On ARM64 a change to an
inlined helper normally invalidates both the helper and its caller.

## Native TCP burst

Build the loopback echo server and run the client from the repository root.

```sh
axiom build examples/reactor --target native -o /tmp/axiom-echo
python3 bench/performance/reactor.py /tmp/axiom-echo --clients 1024 --runs 5
```

Each JSON line reports one burst. The client establishes all connections
before timing, sends an eight-byte identifier on each, checks every reply
through EOF and requests graceful shutdown after the last run. The server
limit is 1024 connections. Choose fewer clients if the process descriptor
limit is low. The total includes Python scheduling and loopback traffic.
Percentiles measure individual sends through EOF and exclude connection
setup. Compare runs on the same host and Python version.
