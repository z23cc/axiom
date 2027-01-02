# Build the Axiom self-hosting compiler from pure assembly (Zero Rust, Zero LLVM, Zero C Runtime)

Run `sh bootstrap/rebuild-asm.sh` (or `sh bootstrap/rebuild-asm.sh --fast` for a ~3s
3-stage bit-for-bit executable fixed-point build) from the repository root on macOS arm64
or Linux x86_64. `--fast` needs only `cc` to assemble Stage 0 (zero C files, zero Z3,
zero Rust, zero LLVM); full `bootstrap/check.sh` also uses `z3` for quantified/multi-var
verification suites.

The script verifies the SHA-256 digests of the pure-assembly Stage-0 seeds
(`bootstrap/seed/axiomc-darwin-arm64.s` and `bootstrap/seed/axiomc-linux-x86_64.s`),
assembles Stage 0 with `cc` (with **zero `.c` files**), then runs Stage 1, Stage 2,
Stage 3, and `--verify-only` in an **empty `PATH` (`PATH="/nonexistent"`)** purely via
Axiom's direct executable emitters (`--exe-arm64` / `--exe-x86_64`), pure-Axiom runtime
(`boot_rt.ax`), and built-in SMT solver (`boot_smt.ax`). Stage 2 and Stage 3 executables
must be bit-for-bit identical (`cmp second third`).

The rebuilt compiler publishes the standalone ~825 KB native binary at
`target/bootstrap/axiomc-native` (and `target/bootstrap/axiomc`), invoked via `./axiom`
or `./bootstrap/axiomc`.

```sh
sh bootstrap/rebuild-asm.sh --fast
./axiom self-host
sh bootstrap/check.sh "$PWD/target/bootstrap/axiomc-native"
```

### Pure Self-Hosting Architecture (`boot_rt.ax`, `boot_smt.ax`, `--exe-arm64`, `--exe-x86_64`)

The self-hosting compiler (`axiomc_self.ax`, 29 modules, including `boot_graph.ax`, `boot_spec_audit.ax`, `boot_synth.ax`, and `boot_session.ax`) compiles
itself and the full language—including **100% (18/18) of the standard library**
(`std_bytes`, `std_codec`, `std_collections`, `std_compact`, `std_crypto`, `std_ffi`, `std_gguf`,
`std_http`, `std_json`, `std_json_value`, `std_kv`, `std_math` with all 18 pure
contract functions Z3-proven, `std_result`, `std_sync`, `std_thread`, `std_tls13`, `std_tokenizer`, `std_tuple`),
**native IEEE-754 `f64` floating-point**,
**multi-type-parameter generics (`<T, U, ...>`, up to 4 parameters across `u64`,
`i64`, `f64`, `bool`, `str`)**, **`type` aliases & generic structs**,
**`Option`/`Result` combinators (`.map`, `.and_then`, `.map_err`) & `?`**,
**polymorphic `Vec<T>` / `Map<K, V>`**, **tuples & destructuring**,
**owned-container struct moves/borrows**, **hardened zero-LLVM aggregate ABI**,
**capturing & callback closures**, **real OS multi-threaded `Channel<T>` / `spawn` / `Task.join_all()`**,
**typed holes (`?name`)**, and **algebraic `effect` / `handle ... with ...`**—directly
into standalone executables (`--exe-arm64` / `--exe-x86_64`) or relocatable object
files (`--obj-arm64` / `--obj-x86_64`) on **both** Apple Silicon and Linux x86_64 with
**zero Rust, zero LLVM, zero C runtime linked into the compiler, zero `cc`/`as`/`ld`,
and zero external `z3`** on Stage 1–3:

- **100% Pure-Axiom Runtime (`boot_rt.ax`, Zero `.c`/`.h` Files in Repo)**:
  All compiler and user-program runtime primitives—segregated power-of-2 free-list &
  direct kernel `mmap`/`munmap` allocator, real `arena` slab reclamation, O(1) length-headed
  strings (`trim`/`replace`/`split`/`to_lower`/`to_upper`/concat), `Vec<u64>`, `Vec<u8>`,
  `Map<u64, u64>`, `Map<str, u64>`, `StrBuf`, `Out`, FIPS 180-4 SHA-256, Apple Silicon
  Mach-O ad-hoc CodeDirectory signing, IEEE-754 `f64` parser & formatter, POSIX TCP/HTTP
  with `kqueue`/`signalfd4` signal shutdown, `CancelScope`, `JsonDoc`, `HttpRouter`,
  `Channel`/`spawn`, directory traversal, `realpath`, `fork`/`execve`/`wait4`, and Z3
  fallback pipes—are written in 100% pure Axiom (`boot_rt.ax`), self-compiled into
  `boot_rt.o` via `--rt-obj-*` or embedded directly into zero-`cc` executables on
  Darwin arm64, Linux x86_64, Linux arm64, and Windows x86_64 PE32+.
- **Built-in Pure-Axiom Multi-Variable SMT Solver (`boot_smt.ax`)**:
  Sound decision procedure for quantifier-free Boolean + multi-variable linear integer
  arithmetic (up to 16 Int vars, 16 Bool vars, `ite`, constant multiplication, ADT records, `Option<Int>`,
  and `define-fun` expansion) using exact 128-bit signed arithmetic, Boolean constant folding,
  unit-equality substitution, Fourier-Motzkin elimination with GCD floor tightening, early
  conflict pruning, and AST-verified concrete integer model extraction. Proves all 8 compiler
  contracts, `examples/pure_core.ax`, `examples/typestate/ticket.ax`, and >80% of
  `stdlib/std_math.ax` queries with zero external `z3` process, falling back seamlessly to
  external `z3` for quantified, array, or nonlinear obligations.
- **Loop-Weighted Register Allocation & Strength Reduction (`boot_arm64_asm.ax`, `boot_x86_64_asm.ax`)**:
  Assigns the hottest loop-weighted scalar locals to callee-saved registers (`x19..x28` +
  independent `d8..d15` for `f64` on ARM64; `rbx, r12..r15` on x86_64), folds constant-constant
  expressions, eliminates identity ops, and strength-reduces power-of-2 unsigned `/`, `%`, `*`,
  `*%`, and contiguous bitmask ops to single-cycle shifts and masks.
- **Apple Silicon (`Darwin-arm64`) — `--exe-arm64` & `--obj-arm64` (`boot_arm64_obj.ax`)**:
  Pure-Axiom two-pass in-memory AArch64 assembler, streaming machine-code peephole
  optimizer, and both Mach-O `MH_EXECUTE` (ad-hoc SHA-256 signed, ~825 KB standalone
  compiler binary) and `MH_OBJECT` (`.o`) emitters.
- **Linux x86_64 (`Linux-x86_64`) — `--exe-x86_64` & `--obj-x86_64` (`boot_x86_64_obj.ax`)**:
  Pure-Axiom two-pass in-memory System V AMD64 assembler (with native SSE2 `f64`) and
  both static `ET_EXEC` ELF64 (~1.07 MB zero-libc static executable) and `ET_REL` (`.o`)
  emitters.
- **Native Test Runner (`--test-obj-arm64` / `--test-obj-x86_64`)**:
  Compiles and runs every `test "..." { ... }` block natively with per-test
  table isolation.
- **Single-Binary Native CLI, LSP 3.17, Post-Text Substrate, MCP (`--v2` 5-Tool & Legacy 19-Tool) & Standalone Bundle (`target/bootstrap/axiomc-native`)**:
  Built-in `check [--json]`, `build`, `run`, `test`, `self-host`, `graph`, `audit`,
  `spec-audit`, `capsule`, `apply`, `propose-spec`, `session`, `heal`, `mir`, `holes`,
  `sim`, `fuzz`, `cluster-sim`, `infer-specs`, `init`,
  `pkg check`, `doc`, `primer`, `explain <CODE>`, `rename`, `lsp` (pure-Axiom
  LSP 3.17 over stdio with live diagnostics, hover, go-to-definition, document
  symbols, formatting, and `textDocument/completion`), plus pure-Axiom AI agent
  tools (`repo-map`, `context-pack`, `slice`, `impact`, `patch`, `diff-verify`,
  `fmt`, `fix --syntax`, and JSON-RPC 2.0 stdio `mcp` server with **5-tool `--v2`**
  converged mode and **19-tool** legacy mode).
  Run `sh scripts/package-axiomc.sh` to build a self-contained zero-Rust tarball
  (`bin/axiomc` + `runtime/boot_rt.o` + `stdlib/*.ax`).

```sh
# Rust-free seed rebuild -> native zero-as fixed point + check.sh -> target/bootstrap/axiomc-native
sh bootstrap/rebuild-asm.sh

# Standalone single-binary native CLI (`./axiom` or `./bootstrap/axiomc`)
./axiom check        examples/ledger/edge.ax [--json]
./axiom run          examples/ledger/edge.ax
./axiom build        examples/bootstrap_multifile/app_main.ax -o ./app
./axiom test         my_tests.ax
./axiom self-host
./axiom holes        examples/ai_typed_holes.ax [--json]
./axiom sim          examples/verification/sim_counterexample.ax [--json]
./axiom fuzz         examples/verification/sim_counterexample.ax --fn sum_upto_correct --iters 20000 [--json]
./axiom cluster-sim  examples/distributed_buggy.ax [--json]
./axiom infer-specs  my_file.ax [--write] [--json]
./axiom init         my_app --name my_app
./axiom pkg check    my_app --json
./axiom doc          examples/ledger --json
./axiom repo-map     examples/ledger --json
./axiom context-pack examples/bootstrap/bootstrap_target.ax --focus main --json
./axiom slice        examples/bootstrap/bootstrap_target.ax main --json
./axiom impact       examples/bootstrap/bootstrap_target.ax main --json
./axiom patch        my_file.ax --fn main --body "{ 42 }" --write --json
./axiom rename       my_file.ax old_fn new_fn --write --json
./axiom diff-verify  --json
./axiom primer       [--json]
./axiom explain      SIGN_MISMATCH [--json]
./axiom fmt          my_file.ax --write
./axiom fix          my_dir --syntax --write
./axiom lsp
./axiom mcp
sh scripts/package-axiomc.sh
```

The compiler entry point is `axiomc_self.ax`. A fixed point establishes
reproducibility for this input.

## Compiler layout

Start at `axiomc_self.ax` for argument handling and the order of passes.
`boot_state` holds the compiler tables and `boot_subset` lists the supported
language features. The loader, lexer and parser populate the tables.
`find_item` in `boot_names` uses an O(1) hash table (`Tokens.bucket_head`) to
resolve declarations. The checker and prover (`boot_prover` + built-in `boot_smt`)
validate them before the Wasm (`boot_wasm`), ARM64 (`boot_arm64` / `boot_arm64_asm` /
`boot_arm64_obj`) or x86_64 (`boot_x86_64` / `boot_x86_64_asm` / `boot_x86_64_obj`)
backend runs. `boot_rt` provides the self-hosted runtime and kernel syscall engine.
`boot_sys`, `boot_graph`, `boot_cache`, `boot_spec_audit`, `boot_tools`, `boot_session`, and `boot_lsp` implement the standalone
OS helpers, De Bruijn `SpecHash × ImplHash × WitnessHash` dual-hash semantic graph & proof cache,
anti-spec-hacking distinguishing-trace engine, pure-Axiom dev/AI tools (`check --json`,
`graph`, `audit`, `spec-audit`, `capsule`, `apply`, `propose-spec`, `heal`, `mir`, `holes`, `sim`, `fuzz`, `cluster-sim`, `infer-specs`,
`repo-map`, `context-pack`, `slice`, `impact`, `patch`, `diff-verify`, `rename`,
`primer`, `explain`, `fmt`, `fix`, `init`, `pkg`, `doc`, 5-tool `mcp --v2` & 19-tool `mcp`),
the resident multi-agent transactional `session` server, and
the stdio LSP 3.17 server (`lsp` with `textDocument/completion`). The direct binary emitters share
`boot_binary`. Errors go through `boot_diagnostics`.

Tokens, nodes and types have numbers written by hand. `build_words`,
`build_symbols`, `build_constructs`, `build_types` and `type_name` register
them. `check.sh` starts with `numbers.awk`, which reads the sources and refuses
a number with two registrations, a node or token number without one, and a
comparison with a number that an earlier branch has already taken. It does not
see a number that is computed or that arrives in a parameter.

```sh
awk -f bootstrap/numbers.awk bootstrap/boot_*.ax
```

The cleanup stack of the LLVM backend (`CallTmps`) has its own column `entry`
for what an entry is. Its type code only selects the function that releases it.

The subset supports pure modules, an `ensures` clause with several conditions for one
result binding and `if` expressions in functions and contracts. The rebuild runs
`examples/pure_core.ax` and checks that it returns 42.

The compiler refuses each old spelling that `fix --syntax` replaces. The error has
its canonical code, such as `SYNTAX_VIEW`, and the text to write instead. The
few that need a decision by hand are only warnings, and this compiler still accepts
them. `tests/old-syntax.sh` lists both groups.

Imports search the importing file’s directory for `name.ax` and
`name/mod.ax`. The nearest `axiom.toml`, at most three
directories up, adds its `src` directory, its own directory and its dependencies.
A dependency is one line with a relative path to a directory or a file. The loader
ignores `axiom.lock`. Built-in modules resolve from `stdlib/` (or `../stdlib/` in
packaged installations), so run from the repository root. Real paths identify files,
so two spellings or links of one file are one module.

The LLVM subset accepts pure, contract-free `fn(u64) -> u64` callbacks.
A `Secret<label, u64>` parameter may only be read through an explicit
`audit declassify`. LLVM comments mark those reads. Passing secret arguments
to another function is unsupported.

For a new vector that a loop fills, the verifier also guesses that its length is
the counter and that the element which the function returns has the promised
value. In `examples/proof_views.ax`, three functions are proved.
Strict verification can use consecutive immutable literal bindings before a call.
The executable retains its precondition checks and returns 16.

A `while` loop can have `invariant` clauses and one `decreases` measure of type
`u64` or `i64`. The verifier proves that the measure stays nonnegative and gets
smaller in each iteration. It has no effect when the program runs. A loop with
only an `invariant` is proved partially correct, without termination.

For a loop without an `invariant` the verifier guesses candidates from the
condition, the first values of the variables, the branches and the
postcondition, whose clauses about only the parameters and tables are candidates
as they are. It keeps those that Z3 proves on entry and after each iteration,
and checks them again in the proof of the function. It also has to prove that
such a loop ends. This covers binary searches, linear scans and simple sums,
including `examples/partition`, `examples/index_lookup/search.ax` and
`examples/verification/auto_invariant_loop.ax`. An adjacent order in a
precondition extends to all pairs by an induction that Z3 checks. For nested loops
without invariants the verifier also tries what the outer loop knows, and an
order with a gap at the element that the inner loop moves. This proves that the
insertion sort in `examples/quantifiers/ordered_sort.ax` returns a sorted
vector of the same length. Contracts can count elements with
`v.filter(|x| p).count()` in `ensures` and `invariant`. The predicate compares
the element with literals and scalar parameters. A count is at most the length of
the vector, and a length is at most 2^60 - 1, the limit of the runtime. Each
write states how it changes the count, so the verifier can show that a sort loses no element. It
proves `examples/quantifiers/permutation_sort.ax` and
`examples/stable_indices/argsort.ax` without invariants in the source. Loops with
`break` or `continue` have no proof.
The inductive sum example must return 5050.

Z3 stops at a limit of work and not of time, so a proof does not depend on how
busy the machine is. Only a query that hangs ends after ten minutes.

The LLVM backend accepts named `Vec<u64>` values and vector literals as read-only borrows
in ordinary functions. Contracts can use `v.len()` and
`v[i]` to reason about reads. The verifier checks the index
bound on each path. A caller whose preconditions cannot be proved still
needs runtime checks and fails strict verification.
The caller can mutate a named vector after the call. Literal arguments
are evaluated left to right and released in reverse order after the call.
The backend supports `contains` and rejects escaping borrows and mutation
through a borrowed parameter.

A module has one item for each name, whatever its kind. A name means the item
of its own module, or else the visible one of the modules it imports directly.
If two imports have it, write `module::name`. The prefix is the path of the
import, its last part or the alias of `import a::b as c`, or the name in the
header of the file, which can differ from the one in the `import`. Different
modules can define the same names. Only the later ones then get a suffix such as
`.m2` in the output, where the number is that of the module. Imports are not
transitive, but values keep their fields and methods where their type cannot be
named. Library modules such as `std_json`, which the Rust compiler links by
name, need no import.

Only its own module can use an item, a struct field or a method without `pub`.
Columns, variants and the methods of a trait are as visible as what they belong to.
Inherent `impl` blocks on named structs support static functions, `self`,
`mut self` and `take self`. Contracts on these methods are unsupported.

Importing `std_json_value` compiles the original library source together with
the parts of `std_json` that the program can reach. All reachable code must be
in the subset.

A struct field or a local variable can be a `Vec<u64>`, `Vec<u8>`,
`Map<str, u64>`, `Map<u64, u64>` or `StrBuf`. Each container has one owner, the
`let` that binds its constructor or the struct around it, and is released
exactly once on every path. A function can return a struct that owns containers
if the result is a literal or another call. The checker rejects copying,
replacing or passing such a struct, and returning a named one.

`let w = take v;` and `w = take v;` move a container to another variable, and
`let` also moves a struct that owns containers. The old variable has no value
until it gets a new one with `v = ..`. A named container in a field of a new
struct moves there without `take`. `v.clone()` is an independent copy of a
container. `v[i]` and `m[k]` end the program if there is no such element, and so do
`v[i] += x` and `m[k] += x`. `v.get(i)`, `m.get(k)` and `v.pop()` give an Option instead.
`v[i] += x` evaluates `i` and `x` once. `[]` is an empty `Vec<u64>` or
`Vec<u8>`, whichever its place has. A `Vec<u8>` holds 0 to 255: a larger literal
is an error, and another larger value ends the program like an overflow of `+`.
Write `x & 255` for the low 8 bits. Three forms of Stage-0 are refused: moving a
variable from outside of a loop, even if the loop gives it a new value, moving
one from outside of an `arena`, and replacing the value of a `mut` parameter.
`take self` cannot move on to a variable either, because the caller releases it.

Methods borrow such a struct through `self` and change it through `mut self`, also
inside an inner `arena`.
Programs that import `std_bytes` compile the reachable part of its original
source. `Bytes.into_utf8` consumes its variable, and a Result variable has the
methods `is_ok`, `is_err` and `unwrap_or`. The prover reports functions that use
containers other than `Vec<u64>` and `Map<u64, u64>` as unproven.

The ledger gateway in
`examples/ledger/edge.ax` decodes and answers JSON requests and returns 42.

LLVM supports `Result<Success, Error>` with named records for both payloads.
A payload-free error enum also allows a record, `u64`, `bool` or `str` as
the success type. Contracts on enum-backed results remain unsupported.
Exhaustive matches bind each payload. The `?` operator propagates errors
across different success types with the same error type. The ledger replay
example checks both outcomes of a transfer and propagation through `?`.
Strict verification proves four functions across the two modules. The
native replay returns 42.

The LLVM backend also supports signed 64-bit integers and named structs
with `u64`, `bool`, `str` and other named struct fields. String fields retain
their underlying storage lifetime when copied. The checker rejects writes
that would let a string escape its arena. Recursive layouts are rejected. Ordinary functions pass and return structs by
value. Bind a returned struct to a local variable before reading its fields.
The prover supports nested records with `u64` leaves and optional record
fields, including the ledger's `Option<Event>`.
Signed proofs cover `i64` arithmetic, negation and comparisons of like types.
Division rounds toward zero, and a remainder has the sign of the dividend, as in
the compiled program. The verifier proves that a divisor is not zero and that
each result fits. So it refuses `I64.MIN / -1`, `I64.MIN % -1` and `-I64.MIN`,
which end the program like an overflow of `+`. A `u64` in the place of an `i64`
needs `I64.from_bits(x)`. Only literals have no sign of their own. Each step of
their calculation in such a place is an `i64`, and a step that does not fit is
an error.
A shift needs a count below 64. A constant count above it is an error, and
another one ends the program. The prover reports shifts as UNPROVEN.
LLVM stores optional records inline and supports exhaustive `Some` and
`None` matches. Loop exits via `break` and `continue` release local vectors
and close arenas up to the innermost loop boundary.

External functions take and return `u64`, `i64`, `bool`, `str` and the opaque
`Ptr`, or return `unit`. Calls require `Ffi`, and each result is a `Tainted<T>`
until `sanitize`. A `Ptr` can be stored in a struct and passed on, but not
compared or used in arithmetic. Link the C files that define the external
symbols. A struct with an `impl Drop` has one owner and is released exactly
once at the end of its scope, including on `return`, `?`, `break` and
`continue`. A function can return it or lend it to a call. Resources inside
other structs, `Option` or `Result` are refused, and functions that use foreign
values or destructors cannot be proved.

A program that names `HttpRouter` links the parts of `std_http` it can reach,
without an import. `route_fn` takes the name of a `fn(str, str) -> str` without
effects or contracts, because the server calls it from its own threads. An
`HttpHandler` parameter can forward it. `Net.http_post` returns a `Tainted<str>`.
Link `runtime/ax_net.c` and `runtime/ax_hal.c` with such a program. The ledger
example in `examples/ledger/native.ax` serves one request over loopback and
returns 42. The echo server in `examples/reactor/echo.ax` also runs natively.

The key-value server in `examples/resp_kv/server.ax` compiles unchanged. All
six functions with contracts in its core are proved, and other calls check
their preconditions when the program runs. `bootstrap/tests/resp.sh` sends it
pipelined, split, binary and malformed requests over TCP. A
`StrBuf.as_str()` that is only read by a `Str` function or as the key of a
`Map<str, u64>` does not copy the text. Use an `arena` around other uses in a
long loop.

`Clock.unix_seconds()` reads the host clock. `AuditLog.record` evaluates its arguments
in order and returns a sequence number without persisting the payload.

The LLVM subset accepts up to 80 enum types per compilation. Variants can have
`u64`, `bool`, `str`, struct and Option fields. `new Event.Data { n: 1 }`
builds such a variant, and `Event.Data as d => d.n` reads its fields. Enums
with fields cannot be compared with `==`.

Ordinary functions can pass and return enum values. A `match` on a `u64`, an
`i64` or an enum can appear wherever an expression can,
including as a statement. Patterns can be integers, variants,
alternatives joined with `|` and `_`. Each value must have exactly one arm,
and a match on an integer needs a `_` arm. Rust only warns about some programs
that this rule rejects. Arms can be calls without a value. The prover reports
such a match as UNPROVEN.

A `str` has the methods `len`, `byte_at`, `byte_at_or`, `slice`, `slice_eq`,
`slices_eq`, `parse_u64` and `find_byte`, and `==` and `!=` compare its bytes.
The receiver can be any expression, such as `table[i].name.len()`. A range has a
start and an end. `byte_at` faults outside the string, `slice` cuts its range to
the string and the two comparisons of ranges give `false`. `parse_u64` and
`find_byte` return an `Option<u64>`. A byte above 255 to look for is an error, or ends
the program. The checker turns a method or `==` into the
call that the `Str` function has, so later stages see one form. Contracts accept
`len` and `byte_at` of a `str` variable and `==` without string literals. The
program checks them in `requires`. The prover has no model of strings yet and
reports such functions as UNPROVEN.

An Option can hold a named struct, a `u64`, an `i64`, a `bool` or a `str`.
Option variables have the methods `is_some`, `is_none` and `unwrap_or`. A match
on an Option or a Result can end with a `_` arm, and its arms can be calls
without a value. `U64.from_bits` reinterprets an `i64`, and `I64.from_bits` a `u64`. The prover supports
Options of records and of `u64` and Results of records. It reports Options of
other types and enums as unsupported.

Ordinary functions can own, change and return `Vec<u64>` values. A
`take v: Vec<u64>` parameter owns its argument, and the call site marks it with
`take`. A `mut v: Vec<u64>` parameter changes the caller's vector in place. A
returned vector belongs to the `let` that binds it. Every vector is dropped
exactly once on each path, including early returns, loop exits and `?`.

The checker has one ownership model for vectors, containers, resources, structs
and typestates. Each variable has the strongest use that it still allows, in
the order read, loan, change, `mut` loan and move. A call, an assignment or a
loop lowers it while it needs the variable, a move leaves none, and after
alternative paths the smallest one counts. `use_variable` in `boot_checker.ax` is
the only place that finds a conflict. Types differ in three properties: who may
give a value away (`check_transfer`), where a value may go (`check_place`) and
what each path must consume (`must_consume`). `tests/ownership.py` tries every kind of owned variable in every place with each
pair of uses. `ownership.txt` records the expected verdict and output digest for
all 9,514 cases. After a change of the model, update it with
`python3 bootstrap/tests/ownership.py COMPILER --write`.

The verifier proves contracts on these functions. In `ensures`, a parameter
name means its final value and `old(..)` its value on entry. Each `v[i] = x`
is modeled as an array store with a proved index bound. After a call takes a
vector, the caller knows only what the callee's contract states about the
result. The compare-exchange and four-element sorting examples are proved. In
`examples/vector_scans/scans.ax` the verifier infers the invariants of all five
scans, including the copy into a new vector. After a call with a `mut` argument
the caller knows of that vector only what the contract of the callee says. Such
a call must be a whole statement or the value of a `let`, an assignment or a
`return`. `pop` can be a statement or the
value of a `let`. Inside of another expression it is UNPROVEN.

A local `Map<u64, u64>` has a model too: which keys it has, their values and how
many they are. It covers `m[k]`, `m[k] = x`, `get`, `has`, `get_or`, `len`,
`remove` and `clear`, and an `invariant` can use those that change nothing. Each read of
`m[k]` needs a proof that the map has the key.

Variables, whole vectors, table columns and the number of rows are one kind of
place for the verifier. At the head of a loop it forgets every place that the
loop writes and keeps only the proved invariants, which can use `old(..)`. All
other places keep their facts.

Single-column `u64` tables support `fill_seq`, `map_gpu`, `add_all`,
`sum` and `gpu_apply`. The bootstrap compiler runs these operations on the
CPU. A pure `@gpu` function takes one or two `u64` arguments and returns
a `u64`. Each row is checked against its preconditions at runtime when the
verifier cannot prove them. The ten-million-row example checks the numeric result only.

Top-level generic functions support one type parameter used directly
as an argument or result type. The compiler checks the template even
when unused and generates one instance per requested type (`u64` or
`bool`). Generic methods, nested type arguments, effects and contracts
are outside this subset.

Range queries support `all` and `any` over half-open intervals with a single
binding and a pure predicate. In `examples/quantifiers/queries.ax` the
verifier proves four functions. The literal vector in `main` satisfies the
precondition of `ordered_pair` under strict verification.
The LLVM executable checks the precondition and returns 42.

The LLVM typestate subset supports immutable named tokens with one or more
`u64` fields per state or a single record of `u64` fields. A call
consumes its argument with `take`. Every path must consume a token that is a
parameter. Copying a token and reading it after transfer are rejected. The ticket example proves two functions.
The transaction example proves six and checks both commit and rollback.

The escrow example proves the fee bound and payout conservation across
two modules. The prover treats clock reads and audit receipts as independent
`u64` values. The LLVM executable pays 9750 and charges 250.
Durable tables are stored in memory for the life of the process, as in Rust
without `--db`. `Key<Table>` values can index their table, be compared for
equality and be stored in columns or typestate fields. A `Secret<owner, str>`
column is write-only: only `secret(...)` can be written to it and it cannot be
read. A function can return a union of two states of one typestate, and a
`match` with one arm per state reads the result. `@client` functions and
`@server { ... }` blocks run in the same process. The checker rejects direct
client access to server tables and functions and requires the `Net` effect for
a block. Format strings accept `u64`, `i64`, `bool` and `str` values.

The prover models each `u64` or `Key` column as an array and each write as an
array update, so two equal keys name the same cell. It checks the row of every
access and the range of `+=` and `-=`, and supports `old(...)` and a `match` on
the resulting state in `ensures`. In `examples/billing/billing_proven.ax` and
`billing_fullstack.ax` it proves `settle`. It rejects
`billing_buggy_overflow.ax`, which lacks the overflow guard. Calls whose
preconditions depend on table contents keep their runtime check and fail strict
verification. Functions that insert or clear rows, use columns of other types
in the proof or call functions with effects are reported as UNPROVEN.

`for i in a..b` evaluates its bounds once and binds an immutable `u64` or `i64`.
Inclusive ranges and iteration over containers are unsupported. The prover infers
the invariants of a range as for a `while` and needs no measure. It knows that
the variable stays between the bounds and that an empty range changes nothing. A `test` block is checked with every effect
available and leaves no code. In a function, `assert` and `assert_eq` end the
program with exit code 102 if they do not hold. They are no facts for a proof, so
a function with one is UNPROVEN where it needs a proof. As in `axiom check`, the preconditions of calls in a test are not proved.

## Pure-Assembly Seed Provenance & Advancement

Treat `bootstrap/seed/axiomc-darwin-arm64.s` and `bootstrap/seed/axiomc-linux-x86_64.s`
as executable Stage-0 inputs and review their SHA-256 digests in `bootstrap/seed/SHA256SUMS`.

Both seeds are emitted directly from the self-hosted compiler (`--asm-arm64` and
`--asm-x86_64`) and verified to be bit-for-bit fixed points against Stage-2/Stage-3
native `.o` self-hosting (`--obj-arm64` / `--obj-x86_64`).

To advance the pure-assembly seeds after adopting new compiler features or syntax:

1. Teach the current compiler to accept the new syntax/feature first, while keeping
   `bootstrap/*.ax` compilable by the existing Stage-0 seed.
2. Run `sh bootstrap/rebuild-asm.sh` to verify the full 3-stage bit-for-bit fixed
   point and all 65+ compiler suites.
3. Run `sh bootstrap/update-seed.sh` (or `make seed`) to regenerate both
   `bootstrap/seed/axiomc-darwin-arm64.s` and `bootstrap/seed/axiomc-linux-x86_64.s`,
   refresh `bootstrap/seed/SHA256SUMS`, and re-verify the 3-stage fixed point from
   the new seeds.
4. Now compiler sources in `bootstrap/*.ax` can freely use the newly supported syntax.
