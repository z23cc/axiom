# osio

Local filesystem access for native Axiom on macOS and Linux with glibc.
Requires a C11 compiler and libc with BSD `fts`. No external libraries or
network services are needed.

Add `osio = { path = "../packages/osio" }` under `[dependencies]` in the
consumer's axiom.toml, adjusting the relative path. Allow `Ffi` if using a
capability allowlist. Link the adapter when building the consumer. From here:

```sh
cc -std=c11 -c osio.c -o /tmp/osio.o
axiom build example --link-object /tmp/osio.o -o /tmp/osio-example
AXIOM=/absolute/path/to/axiom bash verify.sh
```

The verifier compares the raw bindgen signatures, checks the package and
consumer, then runs C tests and the [Axiom consumer](example/src/main.ax)
in separate temporary directories.

```ax
module sample
import osio as fs;

fn main() -> bool uses { Ffi } {
    let input = sanitize(fs::os_open(fs::join("data", "note"), 0));
    let first = sanitize(fs::os_read(input));
    let closed = sanitize(fs::os_close(input));
    first == 65 && closed == 0
}
```

## Calling conventions

Native returns are tainted. Validate values after `sanitize`. Pass trusted
NUL-free paths and text. C strings stop at the first zero byte. Ffi grants
host filesystem access with the process's privileges. Use stable, trusted
directories. These functions provide no path confinement.

- Status calls return zero on success and negative errno on failure.
  `os_open` and `os_walk` return opaque pointers. `os_valid` returns 1 for
  non-null, 0 for null. Check it immediately. Never mix pointer kinds,
  share a handle concurrently, or reuse a closed handle. Close every valid
  handle exactly once, including on errors.
- `os_open(path, mode)` takes 0 to read, 1 to create or truncate, 2 to
  create or append. `os_read` streams buffered bytes 0–255, -1 at EOF,
  -EIO on read failure. `os_write` writes text and `os_write_byte` accepts
  0–255 including NUL. Check `os_close` for delayed write errors.
- `os_walk(root)` starts a recursive preorder traversal including the root,
  without following symlink entries. Call `os_next` until 0 (end) or a
  negative error, including a missing root. Positive values identify
  directories (1), regular files (2), links (3), or other entries (4).
  Order among siblings is unspecified. `os_path` borrows the current path
  only until the next step or `os_walk_close`. Copy it if keeping it longer.
- `os_mkdir(path, mode)` creates one directory subject to umask.
  `os_rename` follows host rename semantics. `os_remove` removes a file,
  symlink or empty directory. `os_size` returns bytes. `os_mode` reads the
  low nine permission bits and `os_chmod` sets permissions. Metadata calls
  follow symlinks. Modes are decimal 0–511, e.g. 384 for 0600.
- `os_atomic_write(path, text, mode)` writes a new temporary file beside the
  destination, sets the requested permissions, syncs and closes it, then
  renames it over the destination. This replaces a final symlink and does
  not preserve old ownership or metadata. Failures before publication leave
  the destination unchanged and attempt temporary file cleanup. The parent
  directory is not synced, so crash durability is not guaranteed.
- Pure lexical helpers use POSIX separators. `join` lets an absolute child
  override the base. `basename` and `parent` ignore trailing separators.
  Root has an empty basename and is its own parent. A bare name has parent
  ".". No helper resolves dot segments or links.
