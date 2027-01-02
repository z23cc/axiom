# Getting started with Axiom

You will build the pure-Axiom self-hosted compiler, verify and run a contract-checked program, introduce a bug to inspect the prover's counterexample, and test the post-text agent workflow.

## 1. Build and run your first program

From the repository root, build the zero-Rust, zero-LLVM, zero-C compiler (`make build`, ~3s) and verify [`examples/pure_core.ax`](../examples/pure_core.ax) (runs completely offline without needing `z3` on `PATH`):

```sh
make build
./axiom check examples/pure_core.ax --json
./axiom run examples/pure_core.ax
```

Look for `"status":"ok"` with `"proven":1` in `check --json` and `42` in `run`.

To scaffold a new workspace project:

```sh
./axiom init sums --name sums
./axiom check sums/src/main.ax --json
./axiom run sums/src/main.ax
./axiom test sums/src/main.ax
```

## 2. Inspect a contract and break the proof

Save a small contract-checked module as `calc.ax`:

```axiom
module calc

pub fn add_safe(a: u64, b: u64) -> u64
    requires { a <= 1000000 && b <= 1000000 }
    ensures |r| { r == a + b }
{
    a + b
}

fn main() -> u64 {
    add_safe(19, 23)
}

test "unequal_inputs" {
    assert_eq(add_safe(0, 1), 1);
}
```

Verify and test it:

```sh
./axiom check calc.ax --json
./axiom test calc.ax
./axiom spec-audit calc.ax --json
```

`spec-audit` confirms `"verdict":"TIGHT_CATEGORICAL"` (the postcondition uniquely determines the return value for every valid input).

Now replace `a + b` in the body with `a + a` (keeping `ensures` intact) and run:

```sh
./axiom check calc.ax --json
./axiom heal calc.ax --json
```

`check` fails with `"code":"Z3_PROOF_FAILED"`, and `heal` automatically runs deterministic simulation to shrink a failing input counterexample while reporting `"spec_locked":true`.

## 3. Try the post-text agent loop (`capsule`, `apply`, `graph`)

Restore `a + b` or replace the body with a typed hole `?sum` and run:

```sh
./axiom capsule calc.ax ?sum --json
./axiom apply calc.ax --op fill_hole --target ?sum --code "a + b" --write --json
./axiom graph calc.ax --json
./axiom doc calc.ax --json
```

- `capsule` returns the hole's expected type, in-scope bindings, contracts, and contract-only dependency specs.
- `apply` fills `?sum` in place via an in-memory multi-file VFS overlay, checks that `SpecHash` was not mutated, proves the contract, and writes only on verification success.
- `graph` outputs the alpha-equivalent `SpecHash`, `ImplHash`, and `WitnessHash` for each function.

Next steps: read [Post-Text Agent Substrate](post-text-substrate.md), [The Axiom Book](book/README.md), or explore [Axiom Ledger](../examples/ledger/README.md).
