# Native process tools

Use the native LLVM backend on macOS or Linux, with a C11 compiler and
standard descriptors 0, 1 and 2 open. Grant the caller `Ffi`. This gives
native code access to the host, environment and process creation. Choose a
trusted executable, preferably by absolute path. See [the consumer](example/src/main.ax)
and its [path dependency](example/axiom.toml).

From this directory with the repository compiler on PATH:

```sh
cc -std=c11 -c proc.c -o /tmp/proc.o
axiom build example --link-object /tmp/proc.o -o /tmp/proc-example
AX_PROC_TEST=yes /tmp/proc-example --message=hello
bash verify.sh
```

The example prints `[Axiom Native] true`. Verification also accepts
`AXIOM=/absolute/path/to/axiom`, regenerates and compares the bindings,
checks both packages and runs offline C tests. No external libraries are needed.

## Calling from Axiom

Import `proc as p` and declare `uses { Ffi }`. Native results are tainted.
Validate external data before trusting it. Inputs are NUL-terminated strings.
Use `sanitize` at a deliberate trust boundary, as in the example.

- `p::proc_argc()` includes the executable at `p::proc_arg(0)`. Invalid
  indices return an empty string. `p::proc_find("--name")` returns the first
  matching index before a standalone `--`, or -1. Short flags like `-n` work
  individually. `p::proc_value("--name")` accepts `--name=value` and
  `--name value`. A following token starting with a dash is another option.
  Use `=` for negative numbers. Absent and empty values both yield "".
- `proc_env_has(name)` distinguishes a missing variable from a present empty
  value. `proc_env_get(name)` returns "" if missing. `proc_env_set(name, value)`
  and `proc_env_unset(name)` mutate the current process. Consume borrowed
  values before further environment mutations. Serialize environment access
  and spawning with other host code.
- `let child = p::ProcChild.open("/bin/cat");` prepares a command.
  Call `child.add(arg)` once per literal argument, then `child.spawn()`.
  The adapter calls `posix_spawnp` with the current environment and directory.
  It does no shell expansion. The child inherits other non-close-on-exec
  descriptors. Use a single owner and leave SIGCHLD and reaping to the adapter.
- Between spawn and wait, `child.pid()` gives the child PID and
  `child.signal(number)` sends a host signal to that child (15 for SIGTERM,
  9 for SIGKILL). PID is -1 otherwise. Dropping an unwaited child kills and
  reaps it. Descendants are outside this lifecycle.
- `child.wait(input)` concurrently sends stdin over a socket pair and drains
  stdout and stderr pipes. Early stdin closure is allowed. Waiting blocks
  until output EOF and child exit, with no timeout. Descendants retaining
  pipe writers can delay EOF. Each stream is limited to 8 MiB. Overflow
  aborts the child and returns EFBIG.
- Environment mutations, add, spawn, signal and wait return zero on success
  or a positive errno. Check each before continuing. After successful wait,
  `child.status()` gives the exit code or 128 plus the terminating signal.
  `child.size(stream)` and `child.byte(stream, index)` read binary output
  (1 stdout, 2 stderr, zero-based bytes). Invalid or unavailable numeric
  results are -1. `child.text(stream)` borrows a C string until child drop,
  stops at the first NUL and returns "" for unavailable output. Never release
  the generated wrapper's raw handle manually.
