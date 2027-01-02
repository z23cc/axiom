# Pure-Axiom Packages

All packages in this repository are **100% pure Axiom (`.ax`)**, backed directly by
the self-hosted pure-Axiom runtime (`bootstrap/boot_rt.ax`) with zero C source files
or external C libraries required.

| Package | Operations | Implementation |
| --- | --- | --- |
| [reactor](reactor/README.md) | TCP waits, cancellation scopes and deadlines (used by `examples/reactor/echo.ax`) | 100% pure Axiom (`boot_rt.ax` syscalls) |
| [example](example/axiom.toml) | Minimal path-dependency package template | 100% pure Axiom |

## Usage

Declare a path dependency under `[dependencies]` in your project's `axiom.toml`
(see [`examples/reactor/axiom.toml`](../examples/reactor/axiom.toml)) and import
the module in Axiom source. Built-in networking, crypto (`stdlib/std_crypto.ax`),
TLS 1.3 (`stdlib/std_tls13.ax`), and JSON parsing are all implemented in pure Axiom.
