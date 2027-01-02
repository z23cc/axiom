# Modules and effects

A module gives its declarations a namespace. Visibility controls which names
other modules can use. A function's `uses` clause tells callers which effects
they must account for, even across a module boundary.

## Name a module

Save this as `quota.ax`. The first line names the module. Inside it,
`quota::grant` explicitly selects the local function. Here the shorter
`grant` would work too.

```axiom
module quota

pub fn grant(requested: u64, available: u64) -> u64
    ensures |n| { n <= requested, n <= available, n == requested || n == available }
{
    if requested < available { requested } else { available }
}

fn main() -> u64 {
    quota::grant(12, 8)
}
```

With `axiom` and Z3 on your path, run these commands in the same directory.

```sh
axiom check quota.ax --json
axiom build quota.ax -o quota
axiom run quota.ax
```

The checker proves all three [postconditions](contracts.md) for `grant`
with SMT. The first two bound the result. The third rules out returning
less than both inputs. Together they specify the smaller input exactly.
`main` has no contract and appears as `UNCHECKED`. The build produces
`quota`, and the run ends with `=> 8`.

## Choose what to export

Everything is private to its module unless it says `pub`:

- Functions, types and other top-level declarations, methods and struct
  fields each have their own `pub`.
- The columns of a table, the variants of an enum with their fields, and the
  methods of a trait are as visible as what they belong to.
- `main` needs no `pub`.

A WebAssembly module, also the `client.wasm` of `axiom split`, exports `main`
and the functions with `pub`.

Here only `grant` is exported.

## Import a sibling module

To reuse the same function in a package, create an `orders` directory
with this `orders/axiom.toml` manifest.

```toml
[package]
name = "orders"
version = "0.1.0"
entry = "src/main.ax"
```

1. Copy the module header and the entire `grant` declaration, including its
   contract and body, into `orders/src/quota.ax`. Leave out `main`.
2. Start `orders/src/main.ax` with `module orders`. On the next line write
   `import quota as q;`.
3. Copy `main` into that file and change the call to `q::grant(12, 8)`.

From the parent directory, run `axiom check orders --json` and
`axiom run orders`. The same three obligations pass and the result is
still `8`. The manifest selects the entry file. Its imports bring in the
other modules.

With `import quota;`, you can write `quota::grant` or simply `grant`
when the name is unambiguous. With `import quota as q;`, use `q` as
the qualifier in that file. An alias is useful when two modules export
the same name. Import each module you use directly. Importing a module
doesn't bring its own imports into scope.

For a separate package, add a path dependency under `[dependencies]` in the
manifest (`dep = { path = "../dep_pkg" }`). See
[Pure-Axiom Packages](../../packages/README.md) for layout examples.

## Track effects through calls

Neither function above needs a `uses` clause. If a helper reads the clock
with `Clock.monotonic_ms()`, put `uses { Clock }` after its return type and
declare `Clock` on each caller up to `main`. An import or alias leaves
that requirement unchanged.

To keep the quota calculation independent of effects, start
`orders/src/quota.ax` with `pure module quota`. Functions there cannot
declare `uses` or call effectful functions. Keep clock reads in the entry
module and pass any needed values as arguments. See
[pure modules and effects](../pure-modules.md) for the effect names and
rules for tests and external functions.

[Language Reference](README.md) · [All documentation](../README.md)
