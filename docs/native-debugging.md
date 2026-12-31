# Debug and profile a native executable

Build with Clang on the machine that will run the program. Use a separate
output name for the debug build.

```sh
axiom build examples/bootstrap/bootstrap_target.ax --debug -o target/demo
lldb target/demo
```

In LLDB, stop inside the loop, inspect the argument and accumulator, and
advance one source line.

```text
breakpoint set --file bootstrap_target.ax --line 9
run
frame variable n a b i
next
bt
```

In GDB use `break bootstrap_target.ax:9`, `run`, `info args`, `info locals`,
`next` and `bt`. In an IDE select the native executable and an LLDB or GDB
debug adapter. Keep the original sources or map the build directory to your
local checkout. The debug information contains source paths.

The native LLVM backend emits DWARF 5 with source locations and named scalar
variables. A binding such as `Some(n)` is represented by its specialized
variant. Inspect `n.value` for the scalar payload. Nested aggregates inside
variant payloads are not expanded. Generated parallel workers retain native
symbols and frame pointers but lack source-level variable information.
Source locations for built-in functions without a module file can refer to
the entry file.

Axiom code uses Clang `-O0` with frame pointers and disabled tail
calls. The bundled runtime and package C adapters keep their optimization
levels with debug information and frame pointers. Optimized C locals can be
unavailable. External objects, Rust archives and system libraries need
their own symbols. Debug timing can differ substantially from a release
build. Use it to understand stacks and call paths, then measure throughput
on a release build.

`--emit-llvm` optionally retains the IR. `--fast --debug` uses the compact
AXDBG01 map for `axiom inspect-debug`. It does not produce DWARF.

## Sample a running workload

Use a long-running service or repeat a representative workload. The demo
above exits too quickly for sampling. Replace `./server` with the debug
executable and pass its usual arguments. Look for Axiom function names or
their native `axiom_fn_` symbols, then expand into the C adapters. CPU
samples alone cannot explain time spent waiting on a socket or database.

On macOS keep `server.dSYM` beside `server`. Clang invokes `dsymutil` during
linking. Compare the UUIDs before opening a trace in Instruments.

```sh
xcrun dwarfdump --uuid ./server ./server.dSYM
xcrun xctrace record --template 'Time Profiler' --time-limit 15s \
  --output server.trace --launch -- "$PWD/server"
```

On Linux keep the unstripped ELF with the recording. Match its build ID
when analyzing a profile on another host. For mixed stacks that include
libraries built without frame pointers, replace `--call-graph fp` with
`--call-graph dwarf`.

```sh
readelf -n ./server
perf record -F 99 --call-graph fp -- ./server
perf report
```

With samply on either platform, run `samply record ./server` and open the
Flame Graph view in the profiler. Retain the exact executable, matching
symbols and source revision for each deployment.
