# Language coverage matrix

Run from the repository root on a supported JIT host with Z3 installed.

```sh
cargo build --locked --bin axiom
python3 -B bench/syntax/check.py target/debug/axiom > syntax-report.json
```

The runner executes repository fixtures. Review changes to their source before
running it. Each row gets a fresh CLI process and an uncached check. A nonzero
exit means a regression or a measurement error. Counts are for this corpus,
not percentages of the language or its possible programs.

* frontend.json has 32 groups with three accepted examples and one rejected
  example per group, plus one extra boolean hole. Rejection requires the diagnostic code and exit status.
  Warnings are reported separately. Two typed holes are checked for name and expected type but not run.
* contracts.json has 32 adjacent pairs of true and false postconditions.
  A proof needs nonzero, fully discharged SMT obligations. A refutation
  requires a violated postcondition. All 32 pairs now require decisive
  results. For an abstract occurrence count, an additional query can
  restrict every unknown prefix length to zero. A satisfying model then
  refutes the claim exactly. An unsatisfiable restricted query cannot
  prove the unrestricted claim.
* execution.json adds 36 combinations. Each executable example here and in
  frontend.json has an independently specified integer answer. The interpreter
  and JIT must each return it. Four specific JIT diagnostics are recorded as
  unsupported. A wrong answer, crash, timeout or different error fails.

The initial 224 programs yielded 192 front-end accepts, 32 expected errors,
29 proofs, 28 refutations and seven fallbacks. The latter include loop control,
closure application, comptime and a strict occurrence bound. The interpreter
matched all 127 executable cases. The JIT matched 123 and declined four
involving error propagation, union dispatch or multi-field variant payloads.
These samples were selected to exercise features, so they do not estimate
success rates on other code. No native or Wasm execution is implied.

## AST inventory

```sh
AXIOM_SYNTAX_REPORT=1 cargo test --locked --lib syntax_inventory -- --nocapture
```

The Rust test parses the 197 accepted inputs and checks that formatting
preserves the parsed program and is idempotent. With the environment flag
it prints one JSON object per input naming the variants actually observed.
The initial corpus reaches all 108 variants across Item, TypeExpr, ParamMode,
AssignOp, LValue, Stmt, UnaryOp, BinOp, Pattern and Expr. Exhaustive matches
make a new variant in any of those ten enums require a classification. The
test fails if any classified variant has no example.

This measures presence in the parser output. It visits top-level items,
function signatures and contracts, function and test bodies, local type
annotations and nested match patterns. It does not enumerate every location,
token spelling, desugaring, type combination, module boundary or execution
path. Each variant must occur in at least two distinct input programs. Proof and execution results
must be read separately from the CLI matrix.

## Reading the current matrix

Run both steps on the same revision. The CSV maps each observed variant to
the programs containing it. A match means the **program** returned the expected
value. An occurrence might be in a helper or an untaken branch. The CSV
does not imply statement coverage or a proof for every use of a construct.

```sh
AXIOM_SYNTAX_REPORT=1 cargo test --locked --lib syntax_inventory -- --nocapture > inventory.log
python3 -B bench/syntax/coverage.py inventory.log syntax-report.json > coverage.csv
```

The extended corpus has 229 inputs. The closed arithmetic subset of
`comptime` now discharges the threshold contract and refutes its mutation
at x = 5. It covers integer literals and checked addition, subtraction,
multiplication, division and remainder, with all intermediates in
0 through i64::MAX. Unsupported expressions retain the fallback.
One of 64 contract cases remains inconclusive (strict filtered count bound). Except for an explicitly
pinned unique witness, the runner checks the kind of failure, not the
individual values in a solver model.

The ordinary Rust test suite checks the inventory on both CI platforms.
The macOS job also runs the CLI matrix including the Apple Silicon JIT.

## Scalar function composition

Run the full product separately from random seeds with
`AXIOM_COMPOSITIONS=1 cargo test --locked --test generated_backend_matrix -- --nocapture`.
Look for 32 outer functions per backend in the log. Composition mode requires Node, clang and a supported JIT. Each module checks one outer function
and all 32 inner functions composed with it at every input from 0 to 15.
Expected values come from independently specified tables in compositions.json.
Each successful comparison adds 16 plus its result to a host-checked sum, so an empty run cannot pass. A mismatch encodes 1 + 16 * slot + input. Slots 0–31 identify composed
calls, 32–63 standalone inner calls and 64 the standalone outer call.
This measures 1,024 scalar call pairs in 32 modules, not arbitrary syntax trees.

## Immediate scalar closures

`cargo test --locked --test closure_contracts` checks 32 pairs from
closures.json. Each pair uses x in 0..=100. The test requires a proof,
a refutation of the alternate claim and another refutation with x fixed
to the provided witness. The SMT path handles a final immutable local
closure applied immediately to one u64 variable. The body can read captured u64
values. Nested calls and statements in its branches stay outside this rule.
Immediate application prevents mutation between capture and use.

## Range guards

Within the existing 16-iteration unrolling limit, a u64 range may begin
each iteration with a sequence of comparisons of the loop variable with
integer literals. For symbolic conditions the verifier splits the paths,
saving breaks for the code after the loop and advancing continues to
the next iteration. The 32-path budget counts infeasible branches too.
Each guard must contain only a break or a continue and
have no else branch. Processing stops at the first other statement, so a
shadowed index or an earlier side effect cannot be bypassed.

## Distinguishing inputs

Run `cargo test --locked --test contract_replay`. Each negative row supplies a
small Axiom call in `replay`. The same call must type-check on both programs,
return normally on the positive program and trigger EnsuresViolated on the
negative one. These hand-chosen inputs independently exercise the interpreter.
They do not validate every value in a solver model. In particular, [7] and
key 7 falsify the strict count bound even though its SMT result is inconclusive.

### Recursive expressions

Run `AXIOM_TYPED=1 cargo test --locked --test generated_backend_matrix -- --nocapture`.
Each of 32 seeds generates 16 trees of depth 2 through 5. Each internal node
takes a four-bit word and a Boolean. Independent operator tables indexed by
`2*x + b` predict the result for all 32 inputs. The program checks each
result and returns a sum checked by the host. Mismatch codes 1 through 512
are below any successful sum. The interpreter, JIT, LLVM and Wasm run the
same programs. A separate interpreter test checks both ASTs around e-graph
optimization and requires each module to change. This samples compositions,
without claiming equivalence for arbitrary programs or every rewrite.
Set `AXIOM_MATRIX_SEED=7 AXIOM_MATRIX_CASES=1` to replay seed 7.

### Two-input contracts

Run `cargo test --locked --test conditional_contracts`. The 32 capture pairs
and 32 range-guard pairs use two u64 arguments, each in 0..=15. The interpreter
runs all 256 inputs for each proven claim. For each false claim both the
fixture input and the solver model must be in range and independently
trigger a postcondition violation. They may be different inputs.
`closure_contracts` and `range_control` also check shadowing, reachable
division faults, nested breaks, sequential guards and path exhaustion.

### Long conditional updates

A leading continue guard followed by one pure u64 variable update can
rejoin the two branches with a conditional value. The arithmetic checks
still run under the condition that reaches the update. Other bodies keep
the existing path budget.

Run `cargo test --locked --test conditional_contracts long_continues`.
The 96 pairs cover six comparisons, eight lengths (9 through 16) and two
accumulation rules. Each valid contract is also interpreted on all 256
input pairs. Each invalid contract must fail with both a supplied witness
and the solver's own model. The 16-iteration limit still applies.

### Running the loop bodies on four backends

Run `AXIOM_GUARDS=1 cargo test --locked --test generated_backend_matrix -- --nocapture`.
This mode requires the interpreter, JIT, native LLVM and Wasm. It executes
the same 96 bodies without the contracts. Each group combines all six
comparisons and checks every (x, y) in 0..=15 squared. The Rust reference
sums contributions for the complementary predicate and packs the result
for each y in one byte. The generated driver scales by x for the constant
increment cases. The host also compares a positive total outside the failure
code range, so an omitted outer loop cannot report success.
