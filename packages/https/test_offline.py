"""Run with python3 packages/https/test_offline.py. Requires cc, libcurl and openssl."""

import ctypes
import os
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import ssl
import subprocess
import tempfile
import threading
from typing import cast
import unittest
from unittest.mock import patch


BODY = b"before\x00after\xff\x80\r\n"


class Server(ThreadingHTTPServer):
    requests: list[str]


class Handler(BaseHTTPRequestHandler):
    def handle(self):
        try:
            super().handle()
        except ConnectionResetError:
            # A client rejecting the certificate can reset before sending HTTP.
            if getattr(self, "raw_requestline", None):
                raise

    def do_GET(self):
        cast(Server, self.server).requests.append(self.path)
        self.send_response(200)
        self.send_header("Content-Length", str(len(BODY)))
        self.end_headers()
        self.wfile.write(BODY)

    def log_message(self, format, *args):
        pass


@contextmanager
def serve(tls=None):
    with Server(("127.0.0.1", 0), Handler) as server:
        server.requests = []
        if tls:
            server.socket = tls.wrap_socket(server.socket, server_side=True)
        thread = threading.Thread(target=server.serve_forever, args=(0.05,))
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def certificate(directory):
    cert = directory / "localhost.pem"
    key = directory / "localhost.key"
    config = directory / "openssl.cnf"
    config.write_text(
        "[req]\nprompt = no\ndistinguished_name = dn\nx509_extensions = ext\n"
        "[dn]\nCN = localhost\n[ext]\nsubjectAltName = DNS:localhost\n"
        "basicConstraints = critical,CA:TRUE\n"
    )
    subprocess.run(
        ["openssl", "req", "-new", "-x509", "-newkey", "rsa:2048", "-nodes",
         "-days", "1", "-config", config, "-keyout", key, "-out", cert],
        check=True, capture_output=True,
    )
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(cert, key)
    return cert, tls


def compile_library(directory):
    library = directory / "https.so"
    source = Path(__file__).resolve().with_name("https.c")
    subprocess.run(
        ["cc", "-shared", "-fPIC", source, "-lcurl", "-o", library], check=True
    )
    lib = ctypes.CDLL(str(library))
    pointer, integer = ctypes.c_void_p, ctypes.c_longlong
    lib.https_open.argtypes = [ctypes.c_char_p, ctypes.c_char_p]
    lib.https_open.restype = pointer
    for function in (lib.https_error, lib.https_status, lib.https_size):
        function.argtypes = [pointer]
        function.restype = integer
    lib.https_byte.argtypes = [pointer, integer]
    lib.https_byte.restype = integer
    lib.https_release.argtypes = [pointer]
    lib.https_release.restype = None
    return lib


class OfflineHTTPS(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        directory = Path(tmp.name)
        cls.lib = compile_library(directory)
        cert, cls.tls = certificate(directory)
        cls.ca = os.fsencode(cert)
        proxy = patch.dict(os.environ, no_proxy="*", NO_PROXY="*")
        proxy.start()
        cls.addClassCleanup(proxy.stop)

    def get(self, url, ca):
        response = self.lib.https_open(url.encode("ascii"), ca)
        self.assertIsNotNone(response)
        self.addCleanup(self.lib.https_release, response)
        return response

    def test_trusted_binary_body(self):
        with serve(self.tls) as server:
            response = self.get(f"https://localhost:{server.server_port}/binary", self.ca)
            self.assertEqual(self.lib.https_error(response), 0)
            self.assertEqual(self.lib.https_status(response), 200)
            self.assertEqual(self.lib.https_size(response), len(BODY))
            for index, byte in enumerate(BODY):
                self.assertEqual(self.lib.https_byte(response, index), byte)
            for index in (-1, len(BODY)):
                self.assertEqual(self.lib.https_byte(response, index), -1)

    def test_untrusted_certificate(self):
        with serve(self.tls) as server:
            response = self.get(f"https://localhost:{server.server_port}/", b"")
            self.assertNotEqual(self.lib.https_error(response), 0)
            self.assertEqual(server.requests, [])

    def test_hostname_mismatch(self):
        with serve(self.tls) as server:
            response = self.get(f"https://127.0.0.1:{server.server_port}/", self.ca)
            self.assertNotEqual(self.lib.https_error(response), 0)
            self.assertEqual(server.requests, [])

    def test_plain_http_forbidden(self):
        with serve() as server:
            response = self.get(f"http://127.0.0.1:{server.server_port}/", b"")
            self.assertNotEqual(self.lib.https_error(response), 0)
            self.assertEqual(server.requests, [])


if __name__ == "__main__":
    unittest.main()
