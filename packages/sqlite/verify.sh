#!/bin/sh
set -eu
cd "$(dirname "$0")"
sh ../postgres/verify-pool.sh sqlite
