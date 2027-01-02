#!/bin/sh
# Rebuild the Axiom self-hosting compiler cleanly from pure assembly seeds (ZERO Rust).
set -eu
exec sh "$(dirname "$0")/rebuild-asm.sh" "$@"
