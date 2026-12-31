"""Local fixtures for verify-tls.sh. All files live in its temporary directory."""

from contextlib import contextmanager
import os
from pathlib import Path
import socket
import ssl
import subprocess
import sys
import time


def certificates():
    def request(name, *options):
        subprocess.run([
            "openssl", "req", "-new", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
            "-nodes", "-keyout", name + ".key", "-subj", "/CN=" + name, *options,
        ], check=True)

    for ca in ("ca", "wrong"):
        request(ca, "-x509", "-days", "1", "-addext", "basicConstraints=critical,CA:TRUE",
                "-addext", "keyUsage=critical,keyCertSign,cRLSign",
                "-addext", "subjectKeyIdentifier=hash", "-out", ca + ".pem")
    request("server", "-out", "server.csr")
    # Neither identity equals the transport address.
    Path("extensions").write_text("subjectAltName=DNS:redis.test,IP:192.0.2.1\n"
                                  "authorityKeyIdentifier=keyid:always\n"
                                  "extendedKeyUsage=serverAuth\n")
    subprocess.run([
        "openssl", "x509", "-req", "-in", "server.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
        "-CAcreateserial", "-days", "1", "-extfile", "extensions", "-out", "server.pem",
    ], check=True)


@contextmanager
def redis():
    with socket.socket() as tcp, socket.socket() as tls:
        tcp.bind(("127.0.0.1", 0))
        tls.bind(("127.0.0.1", 0))
        plain_port = str(tcp.getsockname()[1])
        tls_port = str(tls.getsockname()[1])
    command = [
        "redis-server", "--bind", "127.0.0.1", "--port", plain_port, "--tls-port", tls_port,
        "--tls-cert-file", "server.pem", "--tls-key-file", "server.key",
        "--tls-ca-cert-file", "ca.pem", "--tls-auth-clients", "no", "--save", "",
        "--appendonly", "no",
    ]
    log = Path("redis.log")
    with log.open("w") as output, subprocess.Popen(command, stdout=output) as server:
        try:
            deadline = time.monotonic() + 5
            while "Ready to accept connections" not in log.read_text():
                if server.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError("Redis failed to start:\n" + log.read_text())
                time.sleep(0.05)
            yield tls_port, plain_port
        finally:
            server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()


def probe_disconnects():
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain("server.pem", "server.key")
    context.num_tickets = 0
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        listener.settimeout(5)
        command = ["./test", str(listener.getsockname()[1]), "disconnect"]
        with subprocess.Popen(command) as test:
            try:
                for _ in range(3):
                    listener.accept()[0].close()
                    client, _ = listener.accept()
                    client.settimeout(5)
                    context.wrap_socket(client, server_side=True).close()
                if test.wait(timeout=5):
                    raise RuntimeError(f"Disconnect test exited with {test.returncode}")
            finally:
                if test.poll() is None:
                    test.kill()


def probe_handshakes():
    names = []

    def check_sni(_sock, name, _context):
        names.append(name)
        if len(names) == 2:
            return ssl.ALERT_DESCRIPTION_ACCESS_DENIED

    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain("server.pem", "server.key")
    context.sni_callback = check_sni
    context.num_tickets = 0
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        listener.settimeout(5)

        def accept():
            client, _ = listener.accept()
            client.settimeout(5)
            return client

        with subprocess.Popen(["./test", str(listener.getsockname()[1])]) as test:
            try:
                with context.wrap_socket(accept(), server_side=True) as first:
                    try:
                        context.wrap_socket(accept(), server_side=True).close()
                    except ssl.SSLError:
                        pass
                    else:
                        raise RuntimeError("Second handshake should have failed")
                    # Before the reopen can finish, slot one must already be closed.
                    if first.recv(1):
                        raise RuntimeError("Unexpected data on partially opened pool")
                context.wrap_socket(accept(), server_side=True).close()
                if names != ["redis.test", "redis.test", None]:
                    raise RuntimeError(f"Unexpected SNI: {names!r}")
                with accept() as stalled:
                    if stalled.recv(1) != b"\x16":
                        raise RuntimeError("Expected TLS handshake record")
                    start = time.monotonic()
                    if test.wait(timeout=6) or time.monotonic() - start < 2:
                        raise RuntimeError("Expected a 3s handshake timeout")
            finally:
                if test.poll() is None:
                    test.kill()


if __name__ == "__main__":
    os.chdir(sys.argv[1])
    certificates()
    with redis() as (tls, plain):
        subprocess.run(["./test", tls, plain], check=True, timeout=12)
        result = subprocess.check_output(["./consumer", tls], text=True, timeout=8)
        if result.strip() != "[Axiom Native] true":
            raise RuntimeError(f"Axiom TLS consumer failed: {result!r}")
    probe_disconnects()
    probe_handshakes()
    print("Redis TLS integration checks passed")
