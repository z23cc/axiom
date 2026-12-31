# Agent primer and contract views

Run `axiom primer` from any directory or read [the generated card](primer.md).
The binary embeds its inputs. The generator formats the first Axiom program
in [the contract reference](reference/contracts.md), fills in the concise
language notes from `src/cli/primer.in.md`, and prints selected public
signatures from the compiler's embedded standard library. Update the notes
when syntax rules change. Edit `PICKS` in `src/cli/primer.rs` to change the
selection. A missing selected declaration fails generation.

Regenerate after edits and commit the result. Linux CI compares the output
byte for byte.

```sh
cargo run --quiet --bin axiom -- primer > docs/primer.md
cargo test --test tooling -- infra_primer::
```

## Read one implementation

```sh
axiom context-pack src --focus quote --hops 1 --bodies focus_only --json
axiom slice pricing.ax quote --budget 900 --bodies focus_only --json
```

For MCP, supply the following tool names and arguments to `tools/call`.

```json
{"name":"axiom_context_pack","arguments":{"root":"src","focus":"quote","hops":1,"bodies":"focus_only"}}
```

```json
{"name":"axiom_slice","arguments":{"source":"module pricing\nfn quote(x: u64) -> u64 { x }","symbol":"quote","budget":900,"bodies":"focus_only"}}
```

- The pack's `skeleton` shows the focus and a workspace neighborhood of
  callers and callees, one hop by default. For an in-memory module replace
  `root` with `source` and omit `hops` to outline the whole module.
- The slice's `slice_source` always includes its target. It adds dependency
  definitions and direct caller contracts as the estimated budget permits
  (default 600 tokens). Increase the budget for large contracts. The graph
  groups implementations by receiver type, so method slices can include
  contracts for related methods.
- Choose one function or a method such as `Point.sum`. Missing and ambiguous
  focuses fail. Other functions keep their signatures, including declared
  `uses`, `fails`, `requires` and `ensures`. Apply edits to the original file.
- Omitting `bodies` preserves the default pack outline and slice behavior.
