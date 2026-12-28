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
