# Verification and execution

## Verification policy

After Tier 0 static checks pass, Tier 1 reports a status for each function. The strictest status in the module determines whether a command can proceed.

| Tier 1 status | Meaning | `check` and `check --incremental` exit code | Interpreter (`run`) | `run --jit` and `build` |
| --- | --- | --- | --- | --- |
| `PROVEN` | Tier 1 proved every generated obligation, with at least one checked. | 0 | Allowed | Allowed |
| `UNCHECKED` | No local proof obligations were checked. | 0 | Allowed | Allowed |
| `FALLBACK_SIM` | Verification was inconclusive, for example due to an unsupported expression or a solver timeout. | 2 | Checks contracts on executed paths | Blocked |
| `PROOF_FAILED` | An obligation has a counterexample, or the input constraints are inconsistent. | 2 | Blocked | Blocked |

Tier 1 checks the function's input constraints separately from its body. An impossible combination of parameter ranges, refinements and `requires` produces `UNSATISFIABLE_PRECONDITION` in the verification note. An inconclusive entry check reports `PRECONDITION_UNKNOWN` and falls back to simulation. A satisfiable entry alone contributes zero proven obligations.

A proof does not follow every value: the result of an effect operation, an element of a container of structs and the bytes of a text are examples. A `requires` clause or a parameter type that depends on such a value is left out of the assumptions. The function is `PROVEN` if its obligations hold without it. If one does not, the note says `PRECONDITION_UNKNOWN` and the status is `FALLBACK_SIM`. A caller cannot prove such a clause either. A string literal cannot contain a NUL byte. Use `Vec<u8>` for bytes that can include zero. For a `str`, a proof knows the length in bytes, `==`, `!=` and `Str.eq`. It also knows that `s.byte_at(i)` is at most 255 and is the same byte each time, but not which one. `s.byte_at(i)` has the obligation `i < s.len()`.

A condition in a `type` holds for every value of that type at every moment. Each write to a variable, field or column of the type, each argument and each result is an obligation, also in a function without a contract. A write to a part, such as `p.a = 0`, must keep the condition on `p`. A condition inside a type argument counts too: each value that gets into a `Vec<Positive>` or an `Option<Positive>` is an obligation. A proof does not follow the body of a closure or of an arm of `handle`, so a function with such a place is `FALLBACK_SIM`. So is a function that writes to such a place in a loop that the proof does not follow: use a `while`, and give it, and each loop inside of it, an `invariant { ... }`.

Every engine also checks the condition while the program runs, right where the value gets into the place, in a test and in a proven function too. A wrong value is a [runtime fault](#runtime-faults) before anything can read it. A variable without a type, as in `let x = p.a`, has no condition. An operation that writes a whole column, such as `T.fill_seq(..)` or `T.map_gpu(..)`, has no such check, so the compiler refuses it for a column whose type has a condition. The keys and values of a map and the elements of a channel are checked like this for every such type, `u8` too. A lookup with `get_or` does not store the default. Writing a number above 255 into a `Vec<u8>` is a runtime fault.

A container keeps the condition of its elements, so a `Vec<u64>` is not a `Vec<Positive>`, and a `Vec<Positive>` is not a `Vec<u64>`. The same holds for a map, a channel, and a type that contains itself, such as `struct Node<T> { v: T, next: Option<Node<T>> }`. The compiler refuses the conversion (`ELEMENT_CONDITION_MISMATCH`): make a new container, and put each element into it in a loop.

One thing has neither a check nor an obligation yet, so do not count on the condition there: a value that a generic function computes and returns inside of another type, such as an `Option<T>` with `x + x`.

A proof assumes the condition on the type of a parameter, and on the type of each field that a struct or a variant declares. It does not assume the condition on a column of a table, on an element of a container, or on a type argument, such as the value in an `Option<Positive>`. A function that needs one of those must check the value or say so in a `requires`.

A method is proven like a function, with the name `Type.method` in the report. It has no contract, so a caller follows its body, as it does for a function without a contract. In a generic function such as `fn f<X: P>(x: X)`, a method of `P` can be the one of any type with an `impl P`. The proof shows that none of these bodies in the program has a fault, and it knows nothing about the result. A module that adds an `impl P` gets its own proof of `f`.

When the verifier specializes generic functions, it keeps a separate proof for a function with a trait bound. A concrete instance can pass even if another implementation prevents the generic proof from passing. Check both rows. An unused generic function with a contract still gets a proof attempt. The fuzzer can run a concrete instance even when it cannot generate values for an abstract type parameter.

A proof also follows the `drop` of a type, at the place where the program runs it. A `drop` that only passes fields of its type to foreign functions, each to a parameter of the same type, changes nothing that a proof knows. In a module with any other `drop`, a function is `FALLBACK_SIM` if it drops the elements of a container, or can leave with `?` while a value with a `drop` is in scope. A generic function that the module does not call with concrete types is `FALLBACK_SIM` there if it drops a value of its type parameter or calls another generic function.

A `decreases` on a function counts only the calls that the function makes of itself. If such a function uses an `effect` of the program, or calls a function that can reach it again, it is `FALLBACK_SIM`, because the handler or the other function can start a run that no measure counts.

The key of a table row is its number, and a program can compare a key with a `u64` by `<`, `<=`, `>` and `>=`. A read or write of `T[k]` in a function with a contract adds the obligation `k < T.len()`, also inside of the contract. A function that gets a key therefore needs `requires { k < T.len() }`. `T.insert(..)` takes one argument per column. A struct passed to a single-column table is the value of that column. A proof knows that `T.insert(..)` adds one row and returns its key. After any other change of the number of rows, such as `T.clear()`, it does not know the number. A caller of a function with a contract knows only what the contract says about the table. If such a function writes a cell and keeps the rows, its `ensures` needs `T.len() == old(T.len())`.

A read `m[k]` of a key that the map does not have stops the program, also in `m[k] += x`. In a function with a contract, such a read adds the obligation that the map has the key, also inside of the contract. Ask `m.has(k)` before, or use `m.get_or(k, v)`. `m.get(k)`, `v.get(i)` and `v.pop()` give an `Option` and have no obligation: they are `None` for a missing key, for an index after the end and for an empty vector. An element that owns memory cannot go into an `Option`, so `get` and `pop` refuse a vector or a map of such elements. A proof follows the keys of a map if they are of type `u64`, `i64`, `Key<T>` or `str`. With `bool` keys such a read is not proven.

A proof result is stored between runs only under a key that belongs to the user and the installed solvers (`axiom/proof.key` in `$XDG_STATE_HOME` or `~/.local/state`). A stored result without a valid seal is ignored.

Tier 1 can discharge simple integer bounds locally. It sends other obligations to Z3, using native bit vectors for supported word operations. If Z3 returns `unknown` for a single `QF_BV` or `QF_BVFP` query, Axiom retries it with `bitwuzla` on `PATH` with a two-second solver limit. The same retry applies to scalar `diff-verify`, checked integer rewrites and backend integer rule tests. Bitwuzla is optional. If it is absent, fails or returns an incomplete answer, verification continues as it would after the original `unknown`. Unbounded integer queries and Alethe evidence stay on their existing paths.

Proofs cover the generated obligations under the function's assumptions. For example, a function with only a `requires` clause can be `UNCHECKED` because it assumes the precondition. When Z3 verifies a caller, it checks the callee's precondition at each modeled call. An `UNCHECKED` caller may pass `check` with an invalid argument. For this reason every engine checks the precondition when the function starts, for each call. That includes a call through a function value and a call of a WebAssembly export. The condition of a refined parameter type, for example `type Port = u64 where self > 0`, is part of the precondition. In compiled code a violation is a [runtime fault](#runtime-faults). The interpreter reports a contract violation. A successful check gives no proof of unspecified behavior or of the generated machine code. For this reason a proof never removes a runtime check. Compiled code keeps its bounds, overflow and division checks unless a range analysis of the generated code shows that they cannot fail.

A contract runs like other code, so it can fault, and Tier 1 proves that it does not. A caller proves that the callee's `requires` can be evaluated, and a function proves the same for its `ensures` and its loop invariants. For example, `ensures |r| { r <= a + b }` needs a `requires` that keeps `a + b` in range. Write `a +% b` if the sum modulo 2^64 is what you mean. A guard such as `b != 0 && a / b > 1` counts. A `decreases` measure uses unbounded integers, so `+`, `-` and `*` in it have no overflow. Tier 1 proves that it has a value: a divisor is not 0, a shift count is below 64, an index is in the vector, and a call has its `requires`. An index, an argument and the body of a function that it calls keep to machine integers. Compiled code never runs it. The interpreter evaluates loop measures with arbitrary precision for integer arithmetic. For example, `0 - i + 2` can pass through a negative intermediate value even when `i` is unsigned. Wider operations consume more of the step budget. A fault, an exhausted budget, or a value that cannot fit where a machine integer is required makes the run inconclusive.

Compiled code runs `requires`, but no `ensures` and no invariant. A call in one of those that never ends would therefore stop only the interpreter, so a proof follows such a call only if it knows that it ends. Write `decreases { ... }` for each loop and for each recursive function that the clause can reach.

Both ordinary and incremental JSON checks return `proof_coverage`. Its `functions` count is the sum of `proven`, `unchecked`, `fallback_sim` and `proof_failed`. The separate `obligations_checked` and `obligations_proven` totals include partial results. These counts cover reported Tier 1 rows only. Zero rows give no evidence, and proving all generated obligations says nothing about missing specifications.

For batched SMT checks, the running process also remembers up to 16,384 individually proved obligations. Reuse requires matching digests of both the shared solver declarations and the full counterexample assertion block, including path conditions. Changing one assertion can leave others reusable. A changed declaration context invalidates reuse for the entire group. This in-memory layer stores only `unsat` results, separately from the existing whole-query caches. CLI function hit counts do not include individual obligations.

To inspect individual results, run `axiom check main.ax --json` and read each entry in `tier1_verifications`. A module with status `OK` can contain `UNCHECKED` functions with zero obligations. The incremental JSON summary counts only `PROVEN` functions under `proven` and counts both blocking statuses under `failed`. Shipping also requires resolved verification obligations.

`run --db` requires the interpreter and reports database initialization and write errors before printing a successful result.

### Runs that check the proofs

`axiom check` runs each `PROVEN` function in the interpreter on up to 1,000 inputs of the engine behind `axiom fuzz`. A proof covers all inputs, so a run that breaks the contract or has a fault means that the compiler is wrong. The function then becomes `PROOF_FAILED` with the fault `proof_contradicted_by_run`, a small input, and a test that repeats the run. Please report such a result as a bug of Axiom.

The runs happen on every check, also if the proof comes from the cache, with `--incremental`, in the daemon and in the MCP tool `axiom_check`. The inputs depend only on the source, so two checks give the same result. `run`, `run --jit` and `build` use the proofs without these runs.

The JSON result lists the runs under `proof_rechecks`:

| `result` | Meaning |
| --- | --- |
| `AGREES` | The body ran on `runs` inputs, and no run breaks the proof. This is a sample and proves nothing more. |
| `CONTRADICTS` | A run breaks the proof. `regression_test` has the test, if a program can write its inputs. |
| `NOT_RUN` | No run says anything about the proof. `reason` tells why. |

A function is not run if it uses an `effect` of the program, because its caller chooses the handler. A run ends without a result where it would call a foreign function, or a function whose proof failed or needs simulation. No foreign code runs, also not from a `drop`. A run can take 50,000 steps, and all runs of one function together 500,000. After four runs without a result there are no more runs. The result is `NOT_RUN` if no run came to an end, for example because no generated input satisfies `requires`.

### Container contracts, captures and independent checks

[Runnable example](../examples/proof_views.ax) · [Offline evidence and trust boundaries](certificates.md#per-function-alethe-evidence)

```sh
axiom check examples/proof_views.ax --json
axiom captures examples/proof_views.ax --json
axiom prove examples/proof_views.ax --fn public_value --noninterference --json
```

- In specifications, use `v.view().len()`, `v[i]` and `m.view().has(k)` on named read-only inputs, locals and results. The supported containers are `Vec<u64>`, `Vec<u8>` and maps with u64 keys and u64 or i64 values. Use a u64 variable or literal for the index. A vector read adds a bounds obligation. A map read adds the obligation that the map has the key. Guards and interpreter contracts lower views to ordinary reads without materializing snapshots. Executable code cannot store a view.
- Tier 1 follows signed elements through vector literals, reads and writes. An empty literal in a branch takes the declared vector type. Each indexed read still needs a bounds proof. For an unknown element of a refined integer type such as `i32`, the proof can use the full range of its underlying word. Writes still have to satisfy the refinement.
- Tier 1 can expand a vector sum with a known length or a direct upper bound through 16 elements in `requires`. The verifier tracks length bounds through `push` and `pop` and applies the limit to the length at the sum. It tries an inductive element relationship for a zero-based identity fill followed by an indexed read. Z3 must prove the base and step before the relationship can be used.
- `captures` summarizes declared effects, possible callback invocations in tasks or arenas, named callback effects and parameter memory that may be returned, shared or stored. Check `limitations` for unresolved generic code and merged origin bits. These are conservative summaries. An empty list does not establish purity.
- `prove --noninterference` compares two runs with the same public inputs and independent `Secret` arguments. It checks the actual implementations, including explicit declassification, without assuming their postconditions. It requires an unrestricted, loop-free scalar function with no effects, calls or failure clauses. Only public return values and arithmetic safety are checked. Timing, resource use, I/O and concurrent observations remain outside this check.

### Compare two versions

```sh
axiom audit-diff before.ax after.ax --json
axiom audit-diff old_checkout/ new_checkout/ --mem --perf
```

`audit-diff` fails when a new version changes something that a person has approved. It loads both programs with their imports, and each side can be a file or a directory. Names are compared by the item that they refer to: a new item that takes over a name of an import is a change of each signature, type and condition that uses it.

- Any change of a type, table, effect, extern, trait, test, import, visibility or signature is a violation. An import also changes when it loads another module. So are a new capability, a stricter `requires`, a weaker `ensures`, an added `declassify` or `sanitize`, a removed assertion or loop invariant, and a `Drop` that comes or goes. New private helpers and new public functions without new capabilities pass, and so does the removal of a private item that is not a table.
- A changed body passes and is listed in `fns_body_changed`, unless a condition depends on it. A `requires`, `ensures`, `decreases`, loop invariant or refinement that reaches the changed definition gives `CONTRACT_HELPER_CHANGED`, although its own text is the same.
- In a directory, only the entry and its imports are compared. Another `.ax` file that changed or is gone gives `FILE_NOT_COMPARED`: compare it on its own.
- `--mem` and `--perf` fail when the measurement could not take place. `mem_status` and `perf_status` say why. `--perf` needs a `main()` without parameters in both versions. Both flags run `main()` of both versions with its real effects, but not when the comparison already refuses the new version. A run of `main()` that takes more than 3 seconds is stopped, and the command ends with an error.

### Inspect contract strength

```sh
axiom check main.ax --strength --json
axiom infer-specs main.ax --strength --json
axiom audit-diff before.ax after.ax --strength --json
```

A proven postcondition can leave the result unconstrained. For example, `r >= 0` holds for every `u64`. The optional `contract_strength` report replaces the return value with an independent input of the declared type and checks all postconditions together under the original preconditions. During inference, individual scalar clauses proved true for an arbitrary result are discarded even without the flag.

The report tests one change at a time, including a tenfold change in a positive constant divisor and replacing the body with zero, false or a matching input. For example, under `1 <= x && x <= 10`, both `x + 1` and `x - 1` meet `r <= 11`. A survivor needs both a Z3 witness of different behavior on a permitted input and a fresh proof of the changed body. The report distinguishes equivalent changes, rejections by postconditions, arithmetic faults and inconclusive results. A surviving change or an unrestricted result triggers `WEAK_OR_VACUOUS_ENSURES`.

- `check` and `infer-specs` report warnings. The original Tier 1 results and code generation policy stay intact. `audit-diff --strength` fails on warnings in the proposed module, including pre-existing ones.
- The analysis considers proven postconditions on read-only `u64`, `i64` and `bool` functions with simple contracts. Mutations cover scalar additions, subtractions, comparisons and boolean operators in supported straight-line and conditional code. The budget allows eight mutations per function and 64 probes per module including independent-result checks. See `truncated`, `vacuous` (null for unknown) and individual outcomes. Finding no survivor does not prove specification completeness.
- MCP accepts `check_strength: true` on `axiom_check`, `axiom_infer_specs` and `axiom_audit_diff`. Incremental cache statistics describe the original verification. Optional probes run separately.

### Infer bounds across sequential loops

For top-level loops, `infer-specs` tries the non-strict form of each strict guard if that bound is missing. For example, a counter can climb to `n` and then descend to `low` under `low <= n`. The first exit establishes `i == n`, which the second loop needs to establish `i >= low`. Inference tries `i <= n` and `i >= low` together and retains them only if the entire function verifies.

### Relate the counter to an accumulator

Consider scanning `count` fixed-width records from a variable byte offset.
Save this as `offsets.ax`.

```axiom
module offsets
fn end_offset(start: u64, count: u64) -> u64
    requires { count <= (U64.MAX - start) / 8 }
    ensures |end| { end == start + count * 8 }
{
    let mut pos: u64 = start;
    let mut i: u64 = 0;
    while i < count {
        pos += 8;
        i += 1;
    }
    pos
}
```

Run `axiom infer-specs offsets.ax --json`. The bound `i <= count` alone leaves
`pos` unconstrained at the next iteration. Inference also tries
`pos == start + i * 8` by replacing the result and limit in the postcondition
with the accumulator and counter. Together these facts prove that each addition
fits and that the final position is correct. The report goes from zero to one
proven function. Recheck `annotated_source` with `axiom check`, or run
`cargo test --test verification -- inferred_loop_bounds::` to reproduce both scan directions,
incorrect strides, an insufficient overflow guard and repeat inference.

This extra attempt uses scalar equalities mentioning both the result and the
limit parameter in a `while counter < limit` or `while counter > limit` loop.
The loop must assign directly to both variables, and the function must return
the accumulator by name. An equality can hold even if neither variable moves.
For every loop it changes, inference also checks a decreasing distance to the
limit in a separate proof unless the loop already has a `decreases` clause.
The temporary measure stays out of the output.

### Complete a partial invariant

Add `invariant { i <= count }` after `while i < count` in the example above.
Inference keeps that clause and adds only the missing position equality.
For a nonempty scan, try adding `count > 0` to `requires` and placing
`end == start + (count - 1) * 8 + 8` before the existing equality in
`ensures`. Both equalities describe the final position, but replacing
`count` with `i` in the first one underflows at loop entry. Inference
discards that candidate and proves the original two postconditions with
the second relation. It never discards a user invariant or postcondition
to make a candidate pass.

### Learn a conjunction from counterexamples

When one top-level loop advances a counter by a constant step, inference
also proposes affine equalities for mutable integers initialized from
constants or read-only integer parameters. A counter advancing from zero
by one while two totals grow by two and three suggests both
`a == i * 2` and `b == i * 3`. These can establish the safety of both
updates and the value of `a + b` even when neither equality alone suffices.
Only integral ratios are proposed. An update under a branch contributes
a hypothesis, never an assumption about which paths run.

Each pass admits up to eight relations, considering postconditions before
update patterns. It tries missing bounds first, then the conjunction.
For a single top-level loop an entry or induction-step counterexample
can identify a proposed relation by its position and expression. Inference
removes that proposal and rechecks the entire remaining conjunction.
A failed arithmetic check, unknown verdict or missing attribution cannot
justify removing a particular fact. Inference can still try individual
relations or bounds within the remaining budget. It never deletes user
clauses. With several top-level loops it does not use loop-local diagnostic
indices to prune proposals.

This is bounded conjunctive elimination (Houdini). It does not learn
arbitrary disjunctions or search every subset. At most ten groups are
tried per function per pass, each with a whole-function proof and at most
one separate progress proof. A ninth relation can be missed. See the
[regressions](../tests/inferred_loop_bounds.rs) and the
[two-accumulator benchmark](../bench/verification/loops.md).

### Infer a quadratic sum

A single loop with a zero-based counter can add an arithmetic progression
before advancing the counter by one. For example, `sum += 2 * i + 1`
starting from zero suggests `sum == i * i`. Inference can discover this
from the updates even if the postcondition only gives upper and lower
bounds.

For the term `k * i + b` and initial accumulator `seed`, the sum of the
first `i` terms satisfies

```text
2 * (sum - seed) = k * i² + (2b - k) * i
```

The generator cancels a common factor of two and moves a negative linear
term to the left. For `sum += i` it proposes `2 * sum + i == i * i`.
This avoids dividing a polynomial or subtracting one from a zero index.
It still checks every intermediate expression for overflow. At `i = 2^32`
the triangular sum fits a u64 but its squared index does not, so the
candidate cannot establish a proof over that full domain.

This rule handles two direct assignments in order, a positive literal
slope and a nonnegative literal intercept. Every candidate uses the same
type, progress and whole-function checks as other relations. The
[series benchmark](../bench/verification/series.md) compares the inferred
source with separately supplied manual controls.

### Derive a cubic prefix from the update

The same inference pass expands sums and products of a zero-based index
and nonnegative integer literals. It inspects at most 64 expression nodes
and accepts nonconstant polynomials of degree at most two. It rejects a
higher-degree product instead of discarding its leading terms.

For a summand `P(i) = a*i² + b*i + c`, the generator solves the exact
coefficient equations `F(0) = 0` and `F(i+1) - F(i) = 6*P(i)`.
It divides out common factors with six before emitting the invariant.
For example, accumulating `i*i` gives
`6 * sum + 3 * i * i == 2 * i * i * i + i`. Accumulating
`3*i*i + 3*i + 1` gives `sum == i*i*i`.
The accumulator seed is subtracted before scaling. Coefficient overflow
stops generation, and a candidate whose intermediate arithmetic cannot
be proved safe is withheld. See the [polynomial benchmark](../bench/verification/polynomial.md).

### Accumulate a changing term

For a zero-based counter, the three updates `sum += term; term += k; i += 1;`
need two simultaneous facts. With initial values `base` and `first` they are

```text
term = first + i * k
2 * (sum - base) + k * i = 2 * i * first + k * i²
```

If the term advances before the addition, the correction `k * i` moves to
the right. The generator uses a positive integer literal step and cancels
a factor of two for even steps. The existing proof checks still cover
intermediate overflow and progress. See the [paired recurrence benchmark](../bench/verification/coupled.md).

### Compose two rectangular loops

For an outer index `i` and an inner index `j` reset to zero in each row,
the number of completed cells is `i * width` at the outer header and
`i * width + j` at the inner header. Inference proposes the two index bounds
and both accumulator relations as one group. Each cell adds a fixed positive
literal to an accumulator initialized from a literal or a read-only parameter.
Both dimensions are read-only u64 parameters, and both indices advance by one.

The checker verifies the resulting function, then checks progress for both
loops using any existing measures or temporary distances to their bounds.
Only the invariants are appended. A failed inner proof blocks the whole group.
The [CLI tests](../tests/nested_inference.rs) recheck the written source with
the cache disabled and verify that a second pass leaves it unchanged.

### Traverse rows of varying length

The inner bound can also be a linear or quadratic polynomial in the row
index, using the same operators and coefficient limits as the single-loop
rule. For a row of length `width(i)` with cell increment `step`, the outer
loop accumulates `width(i) * step` per row. At inner index `j`, the
expression `a - j * step` recovers the value at the start of that row.
This gives an inner invariant from the same prefix polynomial.

For example, `j < i` visits no cells in row zero, while `j < i + 1`
includes the diagonal. A width of `3*i*i + 3*i + 1` visits exactly
`n*n*n` cells over the first `n` rows. Existing measures and invariants
remain in force. Verification includes the partial-row subtraction and
the safety of the bound itself. See the [triangular cases](../tests/triangular_inference.rs)
and [quadratic rows](../tests/nested_inference.rs).

### Prove a property at an arbitrary vector index

For a scan of the form `while i < v.len()` advancing by one, a read-only
`u64` parameter `k` in a postcondition such as `r >= v[k]` can serve as
an observer. If the function returns `best`, the prefix candidate is
`k >= i || best >= v[k]`. The first branch postpones the comparison
until the loop visits that element. For a vector result the generator
also tries `out.len() == i`. For an early return of the scan index, a
postcondition such as `k >= r || v[k] != x` already supplies the guard.

The observer is an ordinary argument. A proof covers all inputs satisfying
the declared preconditions. To conclude that **one result** covers every
valid position, the body must be independent of `k` and the preconditions
must admit every valid `k`. A bound alone does not establish that an
extremum occurs in the vector. The [scan benchmark](../bench/verification/scans.md)
checks the exact edits against independent positive and negative controls.

For a returned position, the generator can also lift `r < v.len()` to
`best < i` or maintain `i > 0` for a scan of adjacent pairs. The
[executable examples](../examples/vector_scans/README.md) distinguish an
upper bound from the first actual maximum, and prove the first inversion
or its absence.

### Conditional invariants from ICE samples

For example, an index starts at zero, increments by one and counts only
the iterations before a read-only threshold. An unconditional stride
equality fails once the threshold is reached. Try `axiom infer-specs` on
this program.

```axiom
pure module sample
fn bounded(n: u64, cap: u64) -> u64
    ensures |r| { if n < cap { r == n } else { r == cap } }
{
    let mut i: u64 = 0;
    let mut a: u64 = 0;
    while i < n invariant { i <= n } {
        if i < cap { a += 1; }
        i += 1;
    }
    a
}
```

After affine attempts fail, the remaining budget can accommodate one
conditional proposal. The ICE learner works over nonnegative integers
with four predicates on the index, threshold and normalized count.
They are `i < cap`, `a == i`, `a == cap` and `a == 0`. Z3 supplies missing
initial states, forbidden exit states and implications from one state
to its successor. For each sample set the learner minimizes decision tree
size over the 65,536 possible Boolean functions of those predicates.
One solution accepts `a == i` before the threshold and `a == cap` thereafter.

The normalized system specifies the minimum of the index and threshold
at every possible exit. It is shared across programs. Only a classifier
with no entry, step or exit counterexample is cached in the process.
An unknown result or exhaustion of 32 rounds yields no new proposal.
The compiler substitutes the actual initial value and positive constant
stride, then checks the original function, including overflow and progress.
The normalized proof alone cannot authorize an edit.

A second positive constant rate is also supported when the condition
tests the index and both branches update the same accumulator. If the
normalized prefix count is `h`, the accumulator represents
`start + h * early + (i - h) * late`. Before the threshold, `h == i`.
In the later branch, `h == cap`. The later subtraction stays inside its
guard. This allows thresholds above the final index without a stronger
input contract. See the [threshold benchmark](../bench/verification/threshold.md).


### Observe an unfinished expression

```sh
axiom holes examples/ai_typed_holes.ax --fn checkout --inputs '[{"cart":{"subtotal":100,"discount":15}}]' --json
axiom holes main.ax --live --json
```

By default `holes` returns static information only. Supply named input objects or use `--live` to run the module's test blocks. MCP `axiom_holes` accepts `source` with optional `fn` and `inputs`, or `live: true`. Each sample stops at the first hole and returns its location, visible values, call stack and observed branch decisions. Join the hit with `typed_holes` by function and location. A sample can also finish without reaching a hole or report a fault. Ordinary execution still stops on unfinished code.

A batch accepts up to 16 samples. Each uses an independent deterministic world with a 10,000-step limit, 64 call frames and the last 64 branch decisions. Arguments support scalars and simple records. Probes reject unsupported operations such as methods, external calls, spawned tasks and arena blocks. Snapshots hide values outside the supported plain types.

### Integer behavior and proof scope

For `u64` and `i64`, binary `+`, `-` and `*` check overflow. Use `+%`, `-%` and `*%` to keep the low 64 bits. Division and remainder by zero fault. Signed division truncates toward zero. No `i64` holds the negative of `I64.MIN`, so `-x`, `x / -1` and `x % -1` are overflows for it. To keep the bits, write `0 -% x`. A shift count must be less than 64, or the shift is an overflow. A constant count is checked by `axiom check`. A left shift drops the bits that it moves out. Signed right shift extends the sign bit.

An integer literal larger than `U64.MAX` is an error everywhere, in any base. A literal written into a `Vec<u8>` must be from 0 to 255. A computed value above 255 is an overflow there. Write `x & 255` to keep the low 8 bits. An integer literal in an `i64` context must be in the range `-9223372036854775808` through `9223372036854775807`. This applies on either side of a binary operator with an `i64` operand. A `u64` variable in such a place is an error (`SIGN_MISMATCH`): write `I64.from_bits(x)` to keep all 64 bits. To interpret a larger positive literal as a signed bit pattern, write `I64.from_bits(18446744073709551615)`, which gives `-1`.

A calculation that only has literals, such as `0 - 7` or `(2 - 9) * 3`, is signed where the program needs an `i64`: in an argument, an element, a key, a field, a result, a variable with that type, or next to an `i64` operand. So `m.set(1, 0 - 7)` on a `Map<u64, i64>` stores -7. Each literal and each step must fit in an `i64`: `let x: i64 = 9223372036854775807 + 1;` is an error. `+%`, `-%`, `*%` and `<<` keep the low 64 bits, so `1 << 63` is `I64.MIN` there. Without such a place the calculation is a `u64`, and `let y = 0 - 7;` faults.

An integer operation uses the types of its operands. A `u64` variable in it stays a `u64`: with `k: u64`, `let y: i64 = 0 - k;` faults if `k` is not 0. For example, in a function returning `i64`, `(if b { 0 } else { U64.MAX }) >> 63` shifts an unsigned value and returns 1 when `b` is false. To shift the same bits as a signed value, use `I64.from_bits(U64.MAX) >> 63`, which gives -1.

On `Vec<u64>`, `Vec<i64>` and `Vec<u8>`, `v.wrapping_sum()` returns the low 64 bits of the total. The result is `i64` for signed elements and `u64` otherwise. Floating-point vectors use `v.sum()` and return an `f64`. A pipeline such as `v.map(|x| x).sum()` checks for overflow, as does a loop with ordinary `+`.

### Runtime faults

A proof of a call to `Rand.range(lo, hi)` requires `lo < hi`. The sum of an integer range must fit at each step, including the negative prefix of a signed range. Explicit capacities, zero-filled vectors, table fills and tensor constructors must fit the native size limits. For tensor products and Q4 conversions whose storage depends on untracked dimensions, verification falls back to simulation. A proof assumes sufficient memory and stack space. It does not guarantee successful allocation, thread availability or completion within a host resource limit.

An arithmetic fault, a failed assertion, a declared `fail` or an index out of bounds ends the program. The native JIT returns the fault to its caller after joining child tasks, so `axiom test --jit`, the daemon and the MCP server report it and go on. `run --jit` prints it as an error and exits with code 1. On a fault the runtime restores nested arenas and releases live Vec, Map, StrBuf and Channel handles tracked for the invocation. Standalone native binaries print the fault on standard error and exit with code 101 for arithmetic and tables and 102 for the others. WebAssembly traps.

A recursion that is too deep ends the program too. The interpreter stops at 10000 calls. A native program goes on until its stack is full and then ends with the fault `the calls are too deep for the stack` and code 102. On the JIT the whole tool ends that way if the stack runs out inside the runtime, for example while it allocates. An exported library leaves the signals of its host alone, so there the process crashes.

A native program runs its tasks on at most 1024 threads, and a task that waits keeps its thread. If tasks of the program need a thread and all of them wait, that is the fault `too many tasks wait at the same time`. If only the tasks of a request handler need one, that request waits for ever. The interpreter has no such limit.

### Native TCP waits

The [reactor package](../packages/reactor/README.md) exposes bounded TCP waits, parent and child cancellation scopes, per-peer buffer limits and graceful shutdown. The native example uses one event loop for all clients. A timeout passed to `next_event` applies to one wait. A scope created by `with_timeout` shares its remaining time across waits and descendants. When that deadline expires, even an infinite wait returns `TcpEvent.Cancelled`.

### Failed HTTP requests

`Net.http_get` and `Net.http_post` return the body of the reply, whatever its status is. A request that fails returns `""` and prints one line on standard error, such as `Net.http_get 127.0.0.1:8080/x: cannot connect: connection refused`. The line has no query, and no user name or password of an address. A request fails if

- there is no connection, or no byte moves for 30 seconds. A server that sends a byte now and then has no other time limit;
- the reply is not complete: bytes of its `Content-Length` or its last chunk are missing, or its head or a chunk is broken;
- its body has more than 16 MiB or a zero byte, or the rest of the reply has more than 64 KiB;
- it has a transfer encoding other than `chunked`.

### Programs in a server

`axiom mcp`, `axiom daemon` and `axiom studio` do their work in a process of its own. A program may run for 3 seconds, a whole request may take 120 seconds, and both may use 4 GiB of memory. An MCP tool that writes files has no time limit. A program that breaks a limit or crashes gives an error, and the server goes on without its caches. The first 64 KiB of the output come back as data: as a second text block in MCP, and as `output` in the daemon and the studio. Use `axiom run` for a program that needs more.

These limits stop mistakes, not attacks: a program can do what the user who started the server can do.

`axiom studio` prints an address with a secret after `#`. The page works only with this complete address, and requests from other sites are refused.

### Scope of proof tools

- `synth` requires a complete proof with at least one obligation per function, no remaining holes or static errors, and all tests passing for `fully_proven`.
- `diff-verify` compares the return value and first arithmetic fault for supported scalar functions. Unsupported constructs can yield `UNCHECKED`.
- `superopt` reports the fastest measured candidate separately from source equivalence. A winning time comes from three runs on one input. The Z3 checks in [the native rule tests](../src/backend/integer/rules.rs) cover selected integer guards and reductions. They leave register allocation and the rest of the compiler outside the proof.

### Scalar floating-point contracts

`check` and `prove` use Z3's `QF_BVFP` logic for pure, loop-free functions over `f64` and `bool` with no calls. The supported operations include comparisons, negation, addition, subtraction, multiplication, division, Boolean conditions, local bindings and branches. Arithmetic rounds to the nearest binary64 value with ties to even. Each operation rounds once: only `@fast_math` lets a backend fuse a multiplication with an addition. The verifier excludes `@fast_math` and remainder.

```axiom
fn identity(x: f64) -> f64 requires { x == x } ensures |r| { r == x } { x + 0.0 }
```

Removing the precondition admits NaN, which compares unequal to itself. `check --json` reports each floating-point input in a counterexample as its exact 64 bits in hexadecimal. For example, `#x8000000000000000` is negative zero. Both zeros compare equal, but their reciprocals have opposite signs. Floating-point proofs do not support `--noninterference` or [Alethe export](certificates.md#per-function-alethe-evidence).

### Replaying a failure

Pass the complete `replay_seed` back to `axiom sim file.ax --seed <URI>` or `axiom cluster-sim file.ax --seed <URI>` with the same program. A native replay includes the generator prefix length and function name. A cluster replay includes the node count and drop and duplication percentages. Older cluster seeds require the original network settings. Shrinking keeps the observed failure and, for cluster schedules, checks that a send enabled each retained delivery.

Cluster simulation checks the sum of `node_metric` against the **upper bound** from `expected_cluster_sum` after each successful delivery, including duplicates. `CLUSTER_VERIFIED` covers the observed checks only. A run with no checks or a batch that hits the 80-step limit with pending messages reports `CLUSTER_INCONCLUSIVE` unless a fault was found. The first returns exit code 0 and the second 3. A reported bug returns exit code 2.

The totals `invariant_checks`, `unchecked_seeds` and `step_limit_seeds` cover the batch. `last_run` describes the final or failing seed and includes the replay URI, stop reason, pending count and final sum when available. An all-dropped schedule may have a final sum without any delivery checks. For an example of convergence under reordered and repeated updates, run `axiom cluster-sim examples/distributed_max.ax --nodes 3 --drop-pct 0 --dup-pct 40 --seeds 1 --json`. Each version is at most 3. A final sum of 9 after the queue empties means all three replicas reached 3.

## Entry points and backend tests

`axiom run main.ax --jit --fn other` calls `other()` directly. The default is `main()`. Both `--fn other` and `--fn=other` select a single zero-argument entry. The JIT accepts a single scalar result or `unit` and checks entry preconditions before execution. Missing functions, duplicate selectors and unsupported return types produce errors.

Run `cargo test --test optimization -- backend_matrix::` with Clang and Node.js installed. Each shared case has an expected value and separate tests for the interpreter, native JIT (macOS ARM64 or Linux x86_64), LLVM executable and WebAssembly in V8. For a compiler regression, add the smallest reproducing program and its expected result to [the matrix](../tests/backend_matrix.rs). Use [entry tests](../tests/jit_entry.rs) or [verification tests](../tests/verification_policy.rs) for CLI diagnostics and rejection cases.

`axiom diff-fuzz --seeds 500 --json` generates programs and compares the result of the interpreter, the optimized AST and the host JIT. Both native targets must emit code. `--suite ownership` replaces the default stress families with two others: containers that loops, early exits and channels move, share and iterate, and closures whose captures change later. A failure has the generated `source` and a `replay` command for the same compiler version. The MCP tool `axiom_diff_fuzz` takes the same `suite`.

For a release-to-release comparison, see [compiler and runtime benchmarks](../bench/performance/README.md). The script checks program outputs and records cold and warm JIT times, incremental workspace checks, native build times and peak resident memory in separate columns.

### Incremental compilation in the daemon

The daemon keeps the last successfully checked inline source and its report in memory. An identical request can reuse that report and, when available, the linked native code. Each run still executes the program and each test request runs the tests. The daemon drops the syntax tree after the request. When a test or a fresh compilation needs the tree again, the daemon parses the source on demand.

A source edit uses the per-function caches. A request with a path reloads the workspace and its imports. Inconclusive proofs are retried. The response field `compile_us` measures JIT compilation only. Measure a full request over the socket to include JSON decoding, checking and transport.

### SSA and allocation optimizations

The SSA optimizer reuses dominating values and recognizes small associative trees of wrapping and bitwise operations. It preserves checked arithmetic order, floating-point order and potentially faulting calls. The checked unsigned SIMD reduction accumulates four independent pairs of 32-bit limbs before widening the result. Tests check carry and fault equivalence with Z3 and compare the runtime kernel to scalar results across alignment offsets and tails.

Inside explicit arenas, eligible loops with local numeric vectors can reclaim scratch storage after each iteration. Aliases, early exits, external references or observed memory counters inhibit this optimization. Adjacent vector constructors followed by straight-line pushes can reserve for multiple destinations. The start may be a u64 literal or a read-only u64 parameter. The exclusive bound can also be an immutable `let end: u64` immediately before the constructors. For a positive constant stride the compiler counts trips before allocation. A runtime guard retains ordinary growth for tiny or oversized fills and possible induction overflow. Speculative capacity is bounded at 8 MiB across the destinations. Modules observing allocation counters skip this optimization. See the [comparison harness](../bench/performance/README.md) to measure these workloads.

SSA bounds and capacity checks share a definition index for each optimization round. SIMD detection delays indexing stack slots until the loop shape matches. Native ARM64 and x86-64 reuse the SIMD candidates detected during function selection. The checked vector map handles eight u64 additions or subtractions per batch. It replays a failing batch in scalar order and preserves writes through the last successful element. Successful CLI execution can hand the checked module directly to the JIT. Full semantic graphs remain available for check reports, rejected programs and certificates.

### Custom GPU maps

For `Table.gpu_apply` and `Table.gpu_apply2`, the compiler selects one of three paths.

- **Direct** runs a single Metal pass for eligible operations such as wrapping arithmetic and bitwise selection.
- **Checked** finds the first faulting row on Metal before writing. A second pass computes and stores the rows preceding that row, or the whole column if every row passed. The CPU resumes at the faulting row to raise the usual error. This extra evaluation can increase the cost of a long loop.
- **CPU only** runs the compiled row function when Metal cannot preserve its semantics, including `f64` computations. For integer columns, a `bool` parameter reads the low bit and an `f64` parameter receives a numeric conversion. Floating-point results written to integer columns truncate toward zero and saturate at the integer limits.

Metal is attempted from 65,536 rows. Set `AXIOM_GPU_DEVICE=measured` to raise the threshold to 262,144 for loop-free kernels with at most two arithmetic operators. Use `cpu` to force CPU execution or `metal` to request Metal even for small tables. Unsupported kernels still use the CPU. `AXIOM_GPU_THREADS` accepts 64, 128 or 256 (default), capped by device limits. If a submitted in-place Metal command fails, execution stops to avoid applying a map twice.

Set `AXIOM_GPU_TRACE=1` to see the actual device, reason, threshold, row count, pipeline cache status and threadgroup size on stderr. On replay, `cpu_from` gives the first row left for the CPU. The device is `mixed` if Metal committed a prefix or `cpu` when row zero faulted. On macOS, `init_ns` records Metal initialization and waiting, `pipeline_ns` covers pipeline lookup or creation, and `dispatch_ns` covers submission through completion. These timings exclude CPU fallback execution. See the [device comparison](../bench/performance/README.md) for whole-call measurements.

## Ownership and native execution

An operand that creates a temporary keeps it alive through the rest of its statement. For example, in `let v = [read(make()), next()];`, the temporary from `make()` is dropped after `next()`. A vector literal inside an expression is a temporary too, so `[make()].len()` drops its elements at the end of the statement. Each condition of an `if` or `while` and the range of a `for` have their own lifetime. A container that a `for` makes for itself, as in `for x in open().rows`, lives until the loop ends. It is dropped after the last turn or on a `break`, and a `return` in the body evaluates its value first. An element that the body saves keeps its own share. Indexed assignment evaluates the index before the value, including when a vector stores struct fields in separate columns. A contract may not create a temporary whose destructor has effects.

A concrete struct can implement `Drop`, and structs containing owned or `Drop` fields receive synthesized recursive drop glue (`__ax_drop_glue_<Struct>`). The compiler tracks 3-state ownership (`Owned`/`Borrowed`/`Mixed`), checks destructor signatures and effects, evaluates return values, and inserts cleanup in reverse order for owned locals, `take` parameters, and conditionally-moved owners via per-owner drop flags (`__ax_live_*`). Moving a value with `take` transfers cleanup to the callee. This includes a method's `take self` receiver. A final call finishes before cleanup that can affect it or run a user destructor. Tail calls evaluate their arguments first. They can run after cleanup when the arguments hold only independent values, such as numbers or unchanged parameters borrowed from the caller, and cleanup runs no user destructor. When a function returns one of two owners through a tail `if` or `match`, each branch releases the unused owner.

An unused result at the end of a statement block has the same lifetime as an expression statement. For example, `if ready { open() }` drops the new resource before the next statement, and a loop body drops its unused result on each iteration. If that result comes from another `if` or `match`, it ends in the block that made it, at any depth. A borrowed result stays with its owner.

```axiom
module resources
import std_ffi;

struct Guard { id: u64 }
impl Drop for Guard {
    fn drop(self) uses { Console } { Console.print("released", self.id); }
}
fn consume(take b: OwnedBuffer) -> u64 uses { Ffi } { b.size }
fn main() -> u64 uses { Console, Ffi } {
    let g = new Guard { id: 20 };
    let b = alloc_buffer(41);
    consume(take b)
}
```

`std_ffi` wraps `malloc` and `free` in `OwnedBuffer`. Its `Ptr` is opaque. Foreign code must honor the declared C ABI and pointer lifetime. Use the interpreter or LLVM native builds for this example. Direct JIT does not resolve these extern declarations.

Declare an `extern fn` with the number types of its C prototype: `i32` for `int`, `u8` for `unsigned char`. Every engine passes and reads exactly these types. An argument that does not fit stops the program with an overflow, and a proof has to show that it fits. A result has only the bits of its declared type, so `abs(-300)` declared as `-> u8` is 44. A C function leaves the other bits of the register undefined. If an `int` is declared as `i64`, those bits become part of the number. A proof knows that a result is in the range of its C type, and nothing else about it. It does not assume the condition of an alias such as `type Port = u16 where self > 0`.

### What a container keeps

An unannotated vector of integer literals with a negative element, such as `[0, -8]`, infers `Vec<i64>`. A bare `Vec.new()` or `[]` can also infer this type when its first use is a direct `push` of an `i64` in the same block.

Without an annotation or a direct first `push` of an `i64`, the element type defaults to `u64`. This holds for `Vec.new()`, `Vec.zeroed(n)`, `Vec.with_capacity(n)`, a literal such as `[1, 2]` and `collect()` from an untyped source, and for a variable, a branch or a slice that gets its vector from one of them. Storing an `i64` or `i32` in such a vector is a `TYPE_MISMATCH`, because the sign would get lost. Keys, booleans and unsigned numbers go in without an annotation.

For signed elements, write the type on the binding, as in `let mut v: Vec<i64> = Vec.new();`. If the program says `Vec<u64>` in an annotation, a constructor, a parameter, a field or a result, then `push` and `set` keep the bits of a signed number.

Vectors of `u64`, `i64`, `bool` and `Key<T>` use eight bytes per element. Sorting uses numeric order for integers, `false` before `true` for booleans and row number for keys. On an empty vector, `pop()` yields zero, `false` or the key for row zero. Check the length first when that value could also be an element.

The callbacks of `map`, `filter`, `fold`, `any`, `all` and `find` receive the element in its own type. A slice, a filter and a collected copy keep the element type. A map uses its callback's result type. Signed ranges can also produce a `Vec<i64>`. Integer `find` gives an `i64` with `-1` for a miss. Use `any` or `filter` for booleans and keys, or when `-1` can match. Only numeric pipelines support `sum()`. A signed sum checks each addition as `i64`.

The prover tracks lengths and byte counts for these vectors. Sorting and reversing preserve the length and discard information about the order. The prover does not model signed, boolean or key elements as unsigned values. A proof that needs their contents, such as a signed wrapping total, can fall back to simulation. This can also occur for a condition on an element type.

Map snapshots keep insertion order. For `Map<K, V>`, `keys()` returns a vector of keys and `values()` returns a vector of values. The loop `for (k, v) in m` reads these snapshots. Signed numbers stay signed and booleans stay booleans. Snapshots use full words and retain the range checks of `Vec<u16>`, `Vec<u32>` and `Vec<i32>`, while `u8` yields `Vec<u64>`. To get packed storage, copy the elements into a new `Vec<u8>`. A map cannot hold an `f32`.

Each snapshot keeps a share of any container it holds, even if the map is cleared. A value with a custom `drop` cannot be shared this way. Read it with `m[k]`. Use `m[k]` in compiled programs for structs and enums stored in map entries as well.

For a vector of containers such as `Vec<Vec<f64>>`, a call with `mut rows[i]` can mutate the row or replace it. The call evaluates the index once and writes the final row back to the original vector. An alias of the old row keeps its share.

A vector owns its elements, and a map owns its values. For supported element types, when the type of `x` needs an owner (a vector, a map, a channel, or a struct or enum that has one of these or a `drop`), `v.push(x)`, `v.set(i, x)`, `v[i] = x`, `m.set(k, x)`, `m[k] = x` and the literal `[x]` move `x` into the container. A later use of `x`, or of another name for the same value, is the error `AFFINE_USE_AFTER_MOVE`. A vector or a map in a variable can get a new value after that: `rows.push(row); row = Vec.new();`.

Write `let w = take v;` or `w = take v;` to move a `Vec`, `Map`, `StrBuf` or a struct to another variable. The rules are those of a `take` argument: `v` cannot be used afterward until it gets a new value, and a borrowed value, a field or an element cannot be moved. `v.clone()` makes a copy of a `Vec`, `Map` or `StrBuf` with storage of its own. A container whose elements own memory themselves has no `clone`.

A value that is only borrowed cannot go into a container, because it already has an owner. The error is `MVS_MOVE_FROM_BORROW`. Borrowed values are a parameter without `take`, a field of a struct, an element (`v[i]`), the variable of a `for` over a vector, and the parameters and captures of a closure. A variable that gets one of these with `y = x` borrows it too. Take the value over, or keep a copy:

```axiom
fn add_row(mut grid: Vec<Vec<u64>>, take row: Vec<u64>) { grid.push(row); }
fn add_copy(mut grid: Vec<Vec<u64>>, row: Vec<u64>) { grid.push(row.clone()); }
fn main() -> u64 {
    let mut grid: Vec<Vec<u64>> = [];
    let first = [1, 2];
    add_copy(mut grid, first);
    add_row(mut grid, take first);
    grid.len()
}
```

`let w = v` is refused (`CONTAINER_ALIAS`), because it would give the same vector a second name. So is a mutable name for a container in another value, as in `let mut row = grid[0]`: copy it with `grid[0].clone()`, or change it in place with `grid[0].push(1)`. A change at any depth needs a `mut` name at the start of the place: with `let grid`, `grid[0].push(1)` is refused (`IMMUTABLE_MUTATION`). `let row = grid[0]` only reads the element. It sees later changes of that row, and keeps the old row when `grid[0] = ...` replaces it.

The interpreter, JIT, native builds and WebAssembly run vectors of enums, structs and containers. On WebAssembly, a vector can store a struct or enum inline, including nested fields. Each container field or element occupies one word holding its handle. `len`, indexing and `reserve` count whole elements. An out-of-bounds index or an element allocation too large for linear memory traps.

A vector can also own structs with a custom `drop` and plain scalar or string fields. A literal, `push`, `set` or indexed assignment transfers the element to the vector. Replacement drops the old value immediately. The last owner of the vector drops the remaining elements in index order. Returning a local vector transfers ownership to the caller. A non-generic struct without its own `Drop` may also hold direct resources alongside scalar or string fields. For example, `Vec<Holder>` can own `struct Holder { left: Res, right: Res }` when `Res` has a custom `drop` and only scalar or string fields. Replacing a slot drops `left` and then `right`. Borrowed resources cannot be moved into a slot. Deeper resource nesting remains unsupported (`DROP_IN_VEC`). An early return through `?` runs the same cleanup as an explicit return. A return expression that reads a borrowed element finishes before vector cleanup.

The interpreter, JIT and native builds also support vectors of `JsonDoc`.

A variable that reads an element with a custom `Drop`, including a `JsonDoc` or a struct containing such a resource, borrows it from its map or vector. Finish using it before `set`, indexed assignment, `remove`, `clear`, reassignment of the container or a call that takes it as `mut`. The checker reports `DROP_EXPIRED_BORROW` on a later read, even when the write might affect a different key or index. An argument that borrows an element must stay valid while the remaining arguments are evaluated. For example, `both(m[1], wipe(mut m))` is rejected. A number or string copied out before the change stays valid.

The borrow belongs to the place that the element was read from. After `let x = s.a[1]`, a change of `s.b` keeps `x` valid and a change of `s.a` ends it. A row with a name is an owner of its own. After `let row = m[1]` and `let x = row[0]`, `m.remove(1)` keeps `x` valid because `row` still has it, but a change of the row itself ends `x`. `m[1][0]` has no such owner between. A method with `mut self` counts as a change of all fields. A closure changes a container when it runs, and a handler arm when the handled code does. A `while` condition also reads what the body of the turn before left. A `let` in a contract can name a borrowed element.


A vector releases what each element owns on replacement and final release. This applies recursively to nested containers and to fields of structs and enum variants. For example, replacing a `Some(row)` in a `Vec<Option<Vec<bool>>>` releases the vector's share of `row`. Saving an element with `let x = v[i]` keeps a share of its containers until `x` leaves scope. An element that is used without a name, as in `both(v[i], wipe(mut v))` or `match v[i] { Some(row) if wipe(mut v) => row.len(), _ => 0 }`, keeps one until its statement ends if something in that statement can replace it.

A `for` loop reads the sequence from the start of the loop. Its snapshot retains shared rows until iteration ends. When an element has a custom destructor, the loop borrows the resources for all iterations. If the body can replace an element, it must exit with `break` or `return` on that path before using the borrow again. Discarding the snapshot does not run the destructors a second time.

A map drops a value once: when another value takes its key, when `remove` or `clear` takes it out, or when the map ends, where the values go in the order in which their keys came in. A channel that ends drops what nobody received. A variable that reads a reference-counted value such as a vector from a map keeps its own share of the memory.

### When a parallel block finishes

`parallel` waits for its branches to finish. A branch that calls `spawn` finishes once it has started the task and run the rest of the branch. The task can keep running after the block.

The interpreter runs a new task until it blocks or finishes. Native code can run the caller and the task at the same time. A channel's `len()` immediately after the block can therefore differ between runs. To count messages after all sends, call `Task.join_all()` first. This waits for the caller's spawned tasks and their descendants, including tasks started in the block.

```axiom
fn main() -> u64 uses { Task } {
    let c = Channel<u64>.new();
    parallel {
        spawn { c.send(1); }
        c.send(2);
    }
    Task.join_all();
    c.len()
}
```

The result is 2. If a task needs a message from the caller to finish, send it before joining.

### Native code

LLVM, ARM64 and x86_64 generate code from SSA. Functions outside the promoted subset use full SSA lowering, including nested aggregates, multi-register aggregate returns and guarded matches. Debug builds and unit tests verify full SSA after lowering and after each optimization pass, including for parallel workers.
