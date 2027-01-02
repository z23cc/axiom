# Transactions and single-use tickets

With Axiom and Z3 on PATH, run from the repository root.

```sh
./axiom check examples/typestate/transaction.ax --json
./axiom run examples/typestate/transaction.ax
./axiom check examples/typestate/ticket.ax --json
./axiom run examples/typestate/ticket.ax
sh bootstrap/tests/ticket.sh "$PWD/target/bootstrap/axiomc-native"
sh bootstrap/tests/transaction.sh "$PWD/target/bootstrap/axiomc-native"
```

Both programs return 42. Each function should have a `PROVEN` entry with
at least one checked obligation in `tier1_verifications`.

## Prepare once, then commit or roll back

In [transaction.ax](transaction.ax), `begin(50)` returns a
`Transaction<Open>`. Calling `prepare(take open, 8)` consumes that binding
and yields a `Transaction<Prepared>`. Its `Debit` holds both balances in a
single payload field so the example also fits the JIT's variant layout.

| Call on a prepared transaction | Result type | Balance |
| --- | --- | --- |
| `commit(take pending)` | `Transaction<Committed>` | 42 |
| `rollback(take pending)` | `Transaction<RolledBack>` | 50 |

The two calls are alternatives. Each branch of `settle` consumes its
prepared value once. The example runs two independent transactions to
exercise both outcomes. Tier 1 proves that for every positive amount up
to the opening balance, accepting deducts exactly that amount and rejecting
preserves the opening balance. A caller must establish that precondition.
The example has no error return for an invalid debit.

## Admit one ticket

In [ticket.ax](ticket.ax), `admit(take ticket)` consumes a `Ticket<Issued>`
and returns a `Ticket<Admitted>` for the same seat. The following extra
function would fail Tier 0 checking if added to that file.

```axiom
fn bad() -> u64 {
    let ticket = new Ticket.Issued { seat: 42 };
    let first = admit(take ticket);
    admit(take ticket).seat
}
```

The second call reuses a moved binding (`AFFINE_USE_AFTER_MOVE`).
A second name introduced by `let copy = ticket;` shares the same ticket.
Taking either name consumes both. A separate `new Ticket.Issued` creates
an independent ticket even when its seat number is identical.

Passing `take first` instead supplies the wrong state (`TYPE_MISMATCH`).
Omitting `take` on the first call gives `AFFINE_MISSING_TAKE`.
The native test suites (`bootstrap/tests/ticket.sh` and `bootstrap/tests/transaction.sh`)
also check that each return path consumes its linear `take` parameters. Reading a
parameter on one branch and consuming it only on the other produces an
unconsumed typestate error. Either alias can consume the ticket on its path.

## Scope

The signatures restrict calls to these functions. The checker tracks moves
of the bindings shown here. The constructors remain available, so another
caller can construct a prepared transaction or issue another ticket for
the same seat. These examples establish no global uniqueness or guarantee
that every local value is consumed. Both modules are pure. A host must
handle authorization, persistent state, concurrency, crash recovery and
deduplication across requests.
