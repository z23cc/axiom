#!/bin/sh
# Run from the repository root.
set -eu
if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/ownership.sh ABS_COMPILER' >&2
    exit 2
fi
python3 bootstrap/tests/ownership.py "$1"
echo 'PASS every owned variable in every place, with one release each'
