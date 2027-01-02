# Axiom Language Reference

Use this guide when reading or changing an `.ax` file. It covers the core
language. For standard library signatures, run `./axiom doc stdlib/<mod>.ax --json`
or inspect the [standard library guides](../README.md#standard-library-guides).

| Question | Where to look |
| --- | --- |
| How do I spell a name, literal or declaration? | [Source syntax](syntax.md) |
| What does this type hold, and can I use the value again? | [Types](types.md), [refinements](types.md#refined-types), [ownership and borrowing](types.md#ownership-and-borrowing) |
| How does this expression group, branch or repeat? | [Operator precedence](expressions.md#operator-precedence), [patterns](expressions.md#branches-and-patterns), [loops](expressions.md#loops) |
| Who must satisfy each clause of a function? | [Functions and contracts](contracts.md) |
| What can a caller import, and which effects can it use? | [Modules and effects](modules.md) |

## Read a declaration

For a function you plan to call, resolve the name in the caller's module.
Check the argument types and passing modes, the result type and any
declared effects. Then read `requires` for the caller's obligations and
`ensures` for what the implementation promises. Check the verification
result for that function before relying on the promise.

For semantic graph hashing, contract strength auditing, and agent tooling,
see [Post-Text Agent Substrate](../post-text-substrate.md).
For local path-dependency packages, see
[Pure-Axiom Packages](../../packages/README.md).

[The Axiom Book](../book/README.md) · [Cookbook](../cookbook/README.md) · [All documentation](../README.md)
