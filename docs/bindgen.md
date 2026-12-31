# Generate Axiom bindings for a C header

Run `axiom bindgen` with Clang installed. Put Axiom options before `--` and
the C build's include paths, defines and language standard after it.

```sh
axiom bindgen api.h -o api.ax -- -Ivendor/include -DFEATURE=1 -std=c11
axiom check api.ax
```

For example, given this `api.h`,

```c
#if FEATURE
#define API_VERSION (FEATURE + 1)
unsigned int count(unsigned int n);
#endif
```

the command generates a module named `api` containing

```axiom
pub fn API_VERSION() -> u64 { 2 }
pub extern fn count(n: u32) -> u32;
```

Clang supplies the JSON AST, including types from included files. Bindgen
emits declarations from the requested header only. It uses the same flags
to evaluate integer macros. Quoted includes search the header's directory.
Relative flag paths resolve from the directory where you run the command.

## Options

- `-o FILE` writes the checked module. Omit it to preview the bindings on stdout.
- `--module NAME` overrides the name derived from the header filename.
- `--json` prints the report, including `axiom_source`, `skipped`, `link_flags`
  and `tier0_verified`. It can be combined with `-o`.
- `--pkg-config PKG` asks pkg-config for include and macro options and
  reports linker flags. Explicit flags follow the package options.
- After `--`, use `-I`, `-D`, `-U`, `-F`, `-iquote`, `-isystem` or `-isysroot`
  with a joined or separate value. Also supported are `-include FILE`,
  `-imacros FILE`, `--sysroot=DIR`, `-std=STANDARD` (default `gnu17`),
  `-nostdinc` and `-pthread`. Other options, including output files,
  plugins and target changes, are rejected. Bindings assume the host C ABI.

## Check before linking

Review `// Not bound` comments or the JSON `skipped` list. For example,
variadic functions and functions passing structs by value are skipped.
Generated Axiom structs describe fields and do not promise C layout.
Invalid flags, C parse errors and failed Tier 0 checks leave the output
file untouched. Clang refers to the supplied header text as `<stdin>`.

Link the C implementation separately with `axiom build` and
`--link-object` or `--link-lib`. Callers need `uses { Ffi }` and receive
non-unit results as `Tainted<T>`. Check those values before trusting them.
