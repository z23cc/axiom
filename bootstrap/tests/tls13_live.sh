#!/bin/sh
# Live end-to-end pure-Axiom SHA-512, RFC 8032 Ed25519, X.509 v3 DER cert,
# Per-Thread Lock-Free Slab Allocator & Multi-Threaded TLS 1.3 HTTPS server test
# verified directly against real `curl --tlsv1.3` (ZERO OpenSSL, ZERO C!).
# Run from the repository root.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/tls13_live.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
. bootstrap/tests/_native.sh
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-tls13-live.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

# 1. Verify NIST SHA-512 + Official RFC 8032 Ed25519 Test Vectors + 8-thread TLS slab stress
cat > "$out/ed25519_vec.ax" <<'AX'
module ed25519_vec
import std_crypto;
import std_sync;

fn main() -> u64 uses { Console } {
    // FIPS 180-4 SHA-512("abc")
    let h_abc = Crypto.sha512_hex("abc");
    if h_abc != "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f" {
        Console.print("FAIL sha512(abc):", h_abc);
        return 1;
    }

    // RFC 8032 §7.1 Test Vector 1 (empty message)
    let sk1 = Crypto.hex_decode("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60");
    let pk1 = Crypto.ed25519_public(sk1);
    if Crypto.hex_encode(pk1) != "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a" {
        Console.print("FAIL ed25519 pk1:", Crypto.hex_encode(pk1));
        return 2;
    }
    let sig1 = Crypto.ed25519_sign(sk1, "");
    if Crypto.hex_encode(sig1) != "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b" {
        Console.print("FAIL ed25519 sig1:", Crypto.hex_encode(sig1));
        return 3;
    }
    if !Crypto.ed25519_verify(pk1, "", sig1) {
        Console.print("FAIL ed25519 verify1");
        return 4;
    }
    if Crypto.ed25519_verify(pk1, "tampered", sig1) {
        Console.print("FAIL ed25519 accepted tampered message");
        return 5;
    }

    // RFC 8032 §7.1 Test Vector 2 (1-byte message 0x72)
    let sk2 = Crypto.hex_decode("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb");
    let msg2 = Crypto.hex_decode("72");
    let pk2 = Crypto.ed25519_public(sk2);
    let sig2 = Crypto.ed25519_sign(sk2, msg2);
    if Crypto.hex_encode(pk2) != "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c" {
        Console.print("FAIL ed25519 pk2:", Crypto.hex_encode(pk2));
        return 6;
    }
    if Crypto.hex_encode(sig2) != "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00" {
        Console.print("FAIL ed25519 sig2:", Crypto.hex_encode(sig2));
        return 7;
    }
    if !Crypto.ed25519_verify(pk2, msg2, sig2) {
        Console.print("FAIL ed25519 verify2");
        return 8;
    }

    // 8-thread Per-Thread Lock-Free Slab Allocator stress test (80,000 concurrent Vec/StrBuf alloc+drop)
    let done = AtomicU64.new(0);
    let mut t: u64 = 0;
    while t < 8 {
        let tid = t;
        spawn {
            let mut sum: u64 = 0;
            let mut i: u64 = 0;
            while i < 10000 {
                let mut v: Vec<u64> = Vec.with_capacity(8);
                v.push(tid);
                v.push(i);
                sum +%= v[0] +% v[1];
                i += 1;
            }
            let _p = done.fetch_add(sum);
        }
        t += 1;
    }
    Task.join_all();
    let total = done.load();
    done.destroy();
    // Sum = 8 * (0..9999) + 10000 * (0..7) = 8 * 49995000 + 10000 * 28 = 399960000 + 280000 = 400240000
    if total != 400240000 {
        Console.print("FAIL slab total:", total);
        return 9;
    }
    Console.print("ED25519_AND_SLAB_OK");
    42
}
AX

if [ -n "${AX_EXE_MODE:-}" ]; then
    PATH="/nonexistent" "$compiler" "$AX_EXE_MODE" "$out/ed25519_vec.ax" "$out/ed25519_vec" > "$out/build1.log" 2>&1
else
    "$compiler" "$AX_OBJ_MODE" "$out/ed25519_vec.ax" "$out/ed25519_vec.o" > "$out/build1.log" 2>&1
    ax_link_bin "$out/ed25519_vec" "$out/ed25519_vec.o"
fi
"$out/ed25519_vec" > "$out/ed25519.out"
grep -Fq "ED25519_AND_SLAB_OK" "$out/ed25519.out" || { cat "$out/ed25519.out" >&2; exit 1; }

# 2. Live multi-threaded pure-Axiom TLS 1.3 + Ed25519 + X.509 HTTPS server vs real `curl --tlsv1.3`!
cat > "$out/https_srv.ax" <<'AX'
module https_srv
import std_crypto;
import std_tls13;
import std_sync;

fn main() -> u64 uses { Net, Console } {
    let seed = Crypto.hex_decode("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60");
    let cert = tls13_make_ed25519_cert(seed, "localhost");
    let lfd = Net.tcp_listen_fd(0);
    let port = Net.tcp_bound_port(lfd);
    Console.print("HTTPS_PORT", port);

    let ok_cnt = AtomicU64.new(0);
    let mut handled: u64 = 0;
    while handled < 4 {
        let cfd = Net.tcp_accept_fd(lfd);
        if cfd == (0 -% 1) { break; }
        let s_copy = seed;
        let c_copy = cert;
        spawn {
            let req = tls13_serve_http_conn(cfd, s_copy, c_copy, "Hello from 100% pure-Axiom TLS 1.3 + Ed25519!");
            if req.contains("GET /hello") {
                let _p = ok_cnt.fetch_add(1);
            }
        }
        handled += 1;
    }
    Task.join_all();
    Net.tcp_close(lfd);
    let n = ok_cnt.load();
    ok_cnt.destroy();
    Console.print("HTTPS_SERVED", n);
    n
}
AX

if [ -n "${AX_EXE_MODE:-}" ]; then
    PATH="/nonexistent" "$compiler" "$AX_EXE_MODE" "$out/https_srv.ax" "$out/https_srv" > "$out/build2.log" 2>&1
else
    "$compiler" "$AX_OBJ_MODE" "$out/https_srv.ax" "$out/https_srv.o" > "$out/build2.log" 2>&1
    ax_link_bin "$out/https_srv" "$out/https_srv.o"
fi

if command -v python3 >/dev/null 2>&1 && python3 -c "import ssl; assert 'LibreSSL' not in ssl.OPENSSL_VERSION and hasattr(ssl, 'TLSVersion')" 2>/dev/null; then
    "$out/https_srv" > "$out/srv.log" 2>&1 &
    srv_pid=$!
    port=""
    i=0
    while [ "$i" -lt 100 ]; do
        if grep -Fq "HTTPS_PORT " "$out/srv.log" 2>/dev/null; then
            port=$(awk '/HTTPS_PORT /{print $2; exit}' "$out/srv.log")
            break
        fi
        sleep 0.05
        i=$((i + 1))
    done
    if [ -z "$port" ]; then
        kill "$srv_pid" 2>/dev/null || true
        echo "https_srv failed to bind port" >&2
        cat "$out/srv.log" >&2
        exit 1
    fi
    # Fire 4 concurrent real OpenSSL TLS 1.3 clients against our pure-Axiom HTTPS server!
    cat > "$out/client.py" <<'PY'
import concurrent.futures, socket, ssl, sys

port = int(sys.argv[1])
expected = b"Hello from 100% pure-Axiom TLS 1.3 + Ed25519!"

def fetch(idx):
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    ctx.check_hostname = False
    ctx.verify_mode = ssl.CERT_NONE
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    with socket.create_connection(("127.0.0.1", port), timeout=10) as sock:
        with ctx.wrap_socket(sock, server_hostname="localhost") as ssock:
            ver = ssock.version()
            cipher = ssock.cipher()
            assert ver == "TLSv1.3", f"client {idx}: expected TLSv1.3, got {ver}"
            assert cipher and cipher[0] == "TLS_CHACHA20_POLY1305_SHA256", f"client {idx}: unexpected cipher {cipher}"
            ssock.sendall(f"GET /hello?c={idx} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n".encode())
            chunks = []
            while True:
                data = ssock.recv(4096)
                if not data:
                    break
                chunks.append(data)
            resp = b"".join(chunks)
            hdr, _, body = resp.partition(b"\r\n\r\n")
            assert b"HTTP/1.1 200 OK" in hdr, f"client {idx}: bad status {hdr!r}"
            assert body == expected, f"client {idx}: body mismatch {body!r}"
            return ver, cipher[0]

with concurrent.futures.ThreadPoolExecutor(max_workers=4) as ex:
    results = list(ex.map(fetch, range(4)))
print(f"4/4 OpenSSL ({ssl.OPENSSL_VERSION}) verified: {results[0][0]} / {results[0][1]}")
PY
    if ! python3 "$out/client.py" "$port" > "$out/client.log" 2>&1; then
        kill "$srv_pid" 2>/dev/null || true
        echo "LIVE TLS 1.3 OpenSSL client failed!" >&2
        cat "$out/srv.log" "$out/client.log" >&2
        exit 1
    fi
    wait "$srv_pid" || {
        echo "https_srv exited non-zero" >&2
        cat "$out/srv.log" "$out/client.log" >&2
        exit 1
    }
    grep -Fq "HTTPS_SERVED 4" "$out/srv.log" || { cat "$out/srv.log" >&2; exit 1; }
    echo "PASS tls13_live: RFC 8032 Ed25519 + SHA-512 + 8-thread lock-free slab + 4/4 live OpenSSL TLS 1.3 HTTPS (port $port)"
elif command -v curl >/dev/null 2>&1 && curl --version 2>/dev/null | grep -qi "OpenSSL"; then
    "$out/https_srv" > "$out/srv.log" 2>&1 &
    srv_pid=$!
    port=""
    i=0
    while [ "$i" -lt 100 ]; do
        if grep -Fq "HTTPS_PORT " "$out/srv.log" 2>/dev/null; then
            port=$(awk '/HTTPS_PORT /{print $2; exit}' "$out/srv.log")
            break
        fi
        sleep 0.05
        i=$((i + 1))
    done
    if [ -z "$port" ]; then
        kill "$srv_pid" 2>/dev/null || true
        echo "https_srv failed to bind port" >&2
        cat "$out/srv.log" >&2
        exit 1
    fi
    curl -skS --tlsv1.3 --http1.1 "https://127.0.0.1:$port/hello" > "$out/c1.out" 2> "$out/c1.err" & p1=$!
    curl -skS --tlsv1.3 --http1.1 "https://127.0.0.1:$port/hello" > "$out/c2.out" 2> "$out/c2.err" & p2=$!
    curl -skS --tlsv1.3 --http1.1 "https://127.0.0.1:$port/hello" > "$out/c3.out" 2> "$out/c3.err" & p3=$!
    curl -skS --tlsv1.3 --http1.1 "https://127.0.0.1:$port/hello" > "$out/c4.out" 2> "$out/c4.err" & p4=$!
    wait "$p1" "$p2" "$p3" "$p4" "$srv_pid" || {
        echo "LIVE TLS 1.3 curl failed!" >&2
        cat "$out/srv.log" "$out/c1.err" "$out/c2.err" "$out/c3.err" "$out/c4.err" >&2
        exit 1
    }
    for k in 1 2 3 4; do
        body=$(cat "$out/c$k.out")
        if [ "$body" != "Hello from 100% pure-Axiom TLS 1.3 + Ed25519!" ]; then
            echo "client $k body mismatch: '$body'" >&2
            exit 1
        fi
    done
    grep -Fq "HTTPS_SERVED 4" "$out/srv.log" || { cat "$out/srv.log" >&2; exit 1; }
    echo "PASS tls13_live: RFC 8032 Ed25519 + SHA-512 + 8-thread lock-free slab + 4/4 live curl --tlsv1.3 HTTPS (port $port)"
else
    echo "PASS tls13_live: RFC 8032 Ed25519 + SHA-512 + 8-thread lock-free slab (OpenSSL TLS 1.3 client absent)"
fi
