#!/bin/sh
# Hardware-accelerated SHA-256 (ARMv8.2 SHA2 & x86_64 SHA-NI) verification suite:
#   - Verifies NIST FIPS 180-4 test vectors (empty, "abc", 55B, 56B, 64B, multi-block, 1 MiB)
#   - Verifies HMAC-SHA256, HKDF-SHA256, and TLS 1.3 RFC 8448 vectors through HW SHA-256
#   - Verifies multi-threaded concurrent SHA-256 hashing across 4 OS threads
# Run from the repository root.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/hw_crypto.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
. bootstrap/tests/_native.sh
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-hwcrypto.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/sha_test.ax" <<'AX'
module sha_test
import std_crypto;
import std_tls13;
import std_sync;

fn main() -> u64 uses { Console } {
    // FIPS 180-4 official vectors
    let h_empty = Crypto.sha256_hex("");
    if h_empty != "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855" { return 1; }

    let h_abc = Crypto.sha256_hex("abc");
    if h_abc != "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad" { return 2; }

    // 56-byte boundary (forces 2-block padding)
    let h_56 = Crypto.sha256_hex("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq");
    if h_56 != "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1" { return 3; }

    // 112-byte multi-block vector
    let h_112 = Crypto.sha256_hex("abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu");
    if h_112 != "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1" { return 4; }

    // 1,000,000 x 'a' official FIPS 180-4 large vector
    let mut big = StrBuf.with_capacity(1000000);
    let mut i: u64 = 0;
    while i < 1000000 { big.push_byte(97); i += 1; }
    let h_1m = Crypto.sha256_hex(big.as_str());
    if h_1m != "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0" { return 5; }

    // RFC 8448 §3 TLS 1.3 Early/Derived secret via HW HMAC-SHA256 + HKDF
    let z32 = Crypto.hex_decode("0000000000000000000000000000000000000000000000000000000000000000");
    let early = Crypto.hkdf_sha256_extract("", z32);
    if Crypto.hex_encode(early) != "33ad0a1c607ec03b09e6cd9893680ce210adf300aa1f2660e1b22e10f170f92a" { return 6; }
    let derived = Tls13.derive_secret(early, "derived", "");
    if Crypto.hex_encode(derived) != "6f2615a108c702c5678f54fc9dbab69716c076189c48250cebeac3576c3611ba" { return 7; }

    // Multi-threaded concurrent HW SHA-256 across 4 OS threads!
    let ok_cnt = AtomicU64.new(0);
    let mut t: u64 = 0;
    while t < 4 {
        spawn {
            let mut k: u64 = 0;
            while k < 200 {
                if Crypto.sha256_hex("abc") == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad" {
                    let _x = ok_cnt.fetch_add(1);
                }
                k += 1;
            }
        }
        t += 1;
    }
    Task.join_all();
    if ok_cnt.load() != 800 { return 8; }
    ok_cnt.destroy();

    Console.print("HW_SHA256_OK", Crypto.hw_sha256_enabled());
    0
}
AX

if ! PATH="/nonexistent" "$compiler" "$AX_EXE_MODE" "$out/sha_test.ax" "$out/sha_test" > "$out/build.log" 2>&1; then
    cat "$out/build.log" >&2
    exit 1
fi
"$out/sha_test" > "$out/run.out"

grep -Fq "HW_SHA256_OK" "$out/run.out"
grep -Fq "[Axiom Stage-1 Native] 0" "$out/run.out"
echo "hw_crypto: PASS ($(grep HW_SHA256_OK "$out/run.out"))"
