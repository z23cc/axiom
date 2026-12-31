# Native binary certificates

Use a raw 32-byte Ed25519 signing seed and the corresponding raw 32-byte public key. Keep the seed private. Pin the public key through a trusted channel independent of the executable. PEM and hexadecimal text are unsupported.

For example, generate a fresh pair with Python and the cryptography package in a private directory.

```sh
umask 077
python3 - <<'PY'
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PrivateFormat, PublicFormat, NoEncryption
key = Ed25519PrivateKey.generate()
with open("seed.bin", "xb") as f:
    f.write(key.private_bytes(Encoding.Raw, PrivateFormat.Raw, NoEncryption()))
with open("public.bin", "xb") as f:
    f.write(key.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw))
PY
axiom build main.ax --cert --sign-key seed.bin -o app
axiom verify-bin app --trusted-key public.bin --json
```

Only a successful trusted check returns `valid: true` and `VALID`. The AXCERT02 trailer contains certificate JSON followed by the 64-byte signature, the combined length as a little-endian u64, and the eight-byte magic. Ed25519 signs the bytes `Axiom AXCERT02`, a zero byte and the exact JSON including the executable prefix's SHA-256 and length. Verification checks those bytes against the file and authenticates the claims. It does not rerun Z3 or establish that all functions were proved.

Read `certificate.tier1_results` for function names and statuses. Only `PROVEN` denotes a proof. `FALLBACK_SIM` means the verifier could not complete the proof and does not imply a simulation ran, `UNCHECKED` records no check, and `PROOF_FAILED` records failure. An empty list or zero checked obligations gives no evidence of proof coverage. Tier 0 flags report static check results. Unsigned AXCERT01 files retain the legacy field order and checksum. Only signed AXCERT02 files include the full per-function status list.

## Unsigned and legacy files

```sh
axiom build main.ax --cert -o app
axiom verify-bin app --integrity-only
```

Unsigned builds, ship and self-hosted AXCERT01 outputs can be checked for consistency. A successful integrity check returns `INTEGRITY_ONLY` and `valid: false`. Anyone can recompute these checksums. This mode also skips signature verification for signed files. The keyless library function and MCP verifier perform only this check.

The CLI exits with 0 for a successful requested mode, 2 for a failed verification or omitted trust mode, and 1 for usage or I/O errors. Do not distribute a build after any error. Certificate embedding occurs after compilation, so an output file may already exist.

## Per-function Alethe evidence

Use this optional path for small scalar contracts. It produces a separate directory and leaves the AXCERT02 binary format unchanged. Generation needs Z3 and cvc5. By default it also runs Carcara. Select `--checker builtin` to generate without Carcara or `--checker both` to require both checkers. The example has been tested with cvc5 1.5.0 and Carcara 1.2.0.

```sh
axiom prove examples/proof_views.ax --fn choose --alethe choose-evidence --json
axiom prove examples/pure_core.ax --fn remaining --json
axiom prove examples/pure_core.ax --fn remaining --alethe remaining-evidence --json
```

Both forms of `prove` accept a Boolean `match` with exactly one `true` arm and one `false` arm in either order. The verifier evaluates the scrutinee once and checks each arm under its own path condition. In `remaining`, subtraction is safe because it runs only when `requested <= available`. The scrutinee and both arms must stay within the supported scalar subset. Guards, wildcard patterns and function calls are unsupported. Select `remaining` directly because `main` calls it. The command without `--alethe` needs only Z3.

Use a new directory. Each numbered pair contains the original SMT-LIB counterexample query and the corresponding Alethe refutation. The export uses QF_LIA for loop-free scalar arithmetic and Boolean conditions. Unsupported translations, timeouts and incomplete proofs can occur even for functions that pass the ordinary Z3 check. An error leaves intermediate files for inspection. Only a complete check of every obligation publishes `manifest.json`. The command accepts exactly `valid` from `carcara check`. A `holey` verdict never counts as checked evidence.

The manifest records the function, property, compiler identifier, tool versions, source digests, clause names and digests of the problem and proof files. Keep the returned `manifest_sha256` with the trusted release metadata. Compare the source digests to the intended inputs. A digest supplied by the same untrusted sender as the directory provides no authentication.

### Checking arithmetic rewrites

The exporter requests detailed rewrite steps from cvc5. Some steps use
[Carcara's RARE rule format](https://github.com/ufmg-smite/carcara/blob/carcara-1.2.0/docs/src/checking/rare.md).
The checker configuration includes [eleven typed equalities](../src/cli/linear.rare)
over integers and Booleans. These rules are part of the trust boundary.
The test `linear_rules_are_unconditional_integer_or_boolean_identities`
asks Z3 for a counterexample to each equality without any premises.
Carcara checks each application against its declared rule.

New manifests pin the embedded rule set in `rules_sha256`. On Linux and
macOS the CLI supplies the built-in rules through `/dev/stdin` and refuses
an unfamiliar digest. It never accepts rules from the evidence directory.
Older manifests without a rule digest still use Carcara's default rules.
For a manual check from the repository root, first compare the rule file
digest with the pinned value and run

```sh
carcara check --rare-file src/cli/linear.rare remaining-evidence/0.alethe remaining-evidence/0.smt2
```

That checks one obligation. Replay the whole directory to check all of them.
If a step is unsupported, the CLI keeps the generated SMT inputs for
diagnosis and publishes no manifest.

### Offline replay

Pass the independently pinned digest to recheck every listed problem and refutation. The default built-in checker needs no source files or external tools. Select `--checker carcara` or `--checker both` to require Carcara on PATH.

```sh
axiom replay-proof choose-evidence --digest "$TRUSTED_MANIFEST_SHA256" --json
```

An offline `VALID` covers the formulas listed in the manifest. It relies on the manifest for their provenance and completeness. For example, a list missing one branch can contain valid proofs for all the remaining branches.

### Replay against source

Supply the entry file or project directory independently of the evidence. This mode needs Z3. It reuses the stored proofs and requires no cvc5.

```sh
axiom replay-proof choose-evidence --digest "$TRUSTED_MANIFEST_SHA256" \
    --source examples/proof_views.ax --json
```

The CLI loads and type-checks the workspace, checks the entry module and the complete map of loaded module names to source digests, then runs the same export path as `prove --alethe`. The pinned manifest selects the function and property (`tier1` or `public_return_independence`). Verify that these match your intended claim. The local prover must establish a nonempty set of obligations, including its usual checks on entry assumptions. The regenerated count, order, clause labels and SHA-256 digests of the exact SMT-LIB bytes must match the manifest. Replay then checks the archived file digests and each proof as in offline mode. Any failure stops the command without falling back to offline replay.

Require both `status: "VALID"` and `source_checked: true` when source correspondence matters. This report also names the entry `module`, the recorded `manifest_compiler` and the local `replay_compiler`. The build identifiers are diagnostic. Different compiler builds can agree on every obligation, and even a change to SMT variable names can prevent an exact match. Keep the original toolchain if exact reproduction is required.

This check establishes agreement with the local compiler's translation for the selected function and property. It still trusts the workspace loader, type checker, SMT translation, Z3's entry checks, and the chosen proof checker and its rules. Neither mode verifies the translator itself, coverage of other functions, correspondence to a binary or machine-code correctness.

Run the external integration test with `cargo test --release --test verification -- proof_evidence:: --include-ignored`.
