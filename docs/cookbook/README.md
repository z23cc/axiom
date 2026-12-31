# Axiom Cookbook

Start with the problem you have. Each recipe includes a complete program
and a way to check the result. Use the [build instructions](../../README.md#check-a-function-in-a-minute)
if `axiom` or `z3` is missing.

| Task | Recipe |
| --- | --- |
| Check whether a range fits without overflowing | [Validate bounds](bounds.md) |
| Reject a short or invalid input before using its fields | [Read a byte header](bytes.md) |
| Keep a counterexample after repairing a contract violation | [Write a regression test](regression.md) |
| Decide whether to rely on a function found by search | [Inspect proof evidence](evidence.md) |

## Continue with a project

- [Create a two-file package](../getting-started.md) and check the caller
  against an imported contract.
- [Build an HTTP response](../std-http.md) or [decode JSON](../std-json-value.md)
  before adding network effects.
- [Export a function for another language](../embedding.md) and test it
  from the host.
- [Check a proposed edit in a private session](../semantic-sessions.md)
  and inspect the callers affected by the edit.

[The Axiom Book](../book/README.md) · [Language Reference](../reference/README.md) · [All documentation](../README.md)
