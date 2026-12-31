#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export AXIOM=${AXIOM:-axiom}

"$AXIOM" pkg .
"$AXIOM" check .
"$AXIOM" pkg ../reactor_tls
"$AXIOM" check ../reactor_tls

# Keep the reactor separate from the consumer's Io and Console capabilities.
mkdir "$tmp/src"
cp tests/server.ax.in "$tmp/src/main.ax"
cat > "$tmp/axiom.toml" <<TOML
[package]
name = "server"
version = "0.1.0"
entry = "src/main.ax"

[dependencies]
reactor = { path = "$PWD" }
reactor_tls = { path = "$PWD/../reactor_tls" }

[capabilities]
allow = ["Ffi", "Net", "Io", "Console"]
TOML
"$AXIOM" build "$tmp" -o "$tmp/server"
openssl req -new -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=localhost \
    -addext 'subjectAltName=DNS:localhost' -keyout "$tmp/key.pem" -out "$tmp/cert.pem"
node tests/protocols.mjs "$tmp"
