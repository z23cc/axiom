#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
image=axiom-native-linux:trixie
docker build --platform linux/amd64 -t "$image" -f packages/linux/Dockerfile .
docker run --rm --platform linux/amd64 --network none -v "$PWD:/checkout:ro" "$image"
