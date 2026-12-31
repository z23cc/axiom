# The Axiom Book

How many seats remain if a group wants eight of the last fifty? Start
with a program that answers that question. By the end you will have a
rule a caller can inspect, a proof of what it promises and working
examples that document the boundary.

## Read in order

1. [Run a first program](first-program.md). Read a module, follow the
   values and compare running a file with building it.
2. [Specify the reservation rule](contracts.md). Account for a group that
   is too large and see what the prover can detect.
3. [Represent a decision](data.md). Give success and rejection distinct
   names and handle each outcome.
4. [Give a caller a contract it can use](api.md). Expose a public decision,
   test its documentation and retrieve proof evidence as an agent would.

## Work along

Follow the [build instructions](../../README.md#check-a-function-in-a-minute)
once. Keep `axiom` and `z3` on your PATH. Use a scratch directory for the
programs. Each Axiom block is a complete file, so you can start any chapter
without copying definitions from an earlier one.

For a second pass, try the same three inputs in each chapter. A group of
eight fits in fifty seats. A group of eight fits in exactly eight seats.
A group of nine cannot fit in eight seats. Which results let you tell a
rejection from a successful request for zero seats?

[Language Reference](../reference/README.md) · [Cookbook](../cookbook/README.md) · [All documentation](../README.md)
