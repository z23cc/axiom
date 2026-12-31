# Axiom native crypto

Add `crypto = { path = "../packages/crypto" }` under `[dependencies]` (adjust the
path for your project). See [the consumer](example/src/main.ax) for all calls.
Import with `import crypto as c;`, declare `uses { Ffi }` and handle tainted
returns with `sanitize`. Check the result before using it. Every string operation
returns `""` on failure. Both verification functions return 1 for success and
0 for failure, including malformed inputs.

## Build

From this directory, use a Rust toolchain with a C compiler for ring and an
Axiom native compiler. Populate a fresh Cargo cache once with
`cargo fetch --locked`. All subsequent checks run offline.

```sh
AXIOM=/absolute/path/to/axiom bash verify.sh
```

To link a different consumer, build with `cargo build --offline --locked` and
pass `--link-object /absolute/path/to/target/debug/libaxiom_crypto.a` to
`axiom build`. The adapter borrows Axiom strings by runtime length and returns
runtime-allocated strings. It requires the native runtime.

## Formats and checks

Use independent keys for each purpose. Keys and seeds are 32 bytes encoded
as 64 hex characters. Generate each with `sanitize(c::random_hex(32))`.
Hex outputs are lowercase. Text inputs are UTF-8, including embedded NULs.
Axiom strings do not provide secret erasure.

- `random_hex(count)` uses ring's OS-backed SystemRandom for 1–1,048,576 bytes.
- `aes256gcm_seal(key, plaintext, aad)` returns hex of the random 12-byte
  nonce, ciphertext and 16-byte authentication tag in that order. Rotate
  keys before 2^32 encryptions per key across all writers. Pass the same
  associated data to `aes256gcm_open(key, envelope, aad)`. Success returns
  a literal `+` followed by the authenticated plaintext. Remove exactly
  that prefix after checking success. Empty plaintext therefore returns `+`.
- `hmac_sha256(key, message)` returns a hex tag. Use
  `hmac_sha256_verify(key, message, tag)` for ring's constant-time check.
- `ed25519_public(seed)` derives a hex public key. `ed25519_sign(seed, message)`
  returns a hex signature for `ed25519_verify(public_key, message, signature)`.
  These operations and AES-GCM use ring.
- `jwt_hs256_issue(key, subject, issuer, audience, expires)` uses jsonwebtoken
  with HS256 and an absolute Unix expiry in seconds. Claims are readable.
  `jwt_hs256_subject(key, token, issuer, audience)` returns a nonempty subject
  only after signature, algorithm, expected issuer and audience, and expiration
  checks. It checks nbf when present with zero leeway. This profile uses
  single string claims for sub, iss and aud and integer exp. Supply trusted
  issuer and audience values. The example's fixed 2100 expiry is for smoke
  testing only.
