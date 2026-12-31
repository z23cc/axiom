"""Run with python3 host.py /path/to/libadd.so (or libadd.dylib)."""

import ctypes
import sys
from pathlib import Path

lib = ctypes.CDLL(str(Path(sys.argv[1]).resolve()))
lib.ax_add.argtypes = [ctypes.c_int64, ctypes.c_int64]
lib.ax_add.restype = ctypes.c_int64

for a, b, expected in [(-8, 50, 42), (-(2**53), -1, -9007199254740993)]:
    result = lib.ax_add(a, b)
    if result != expected:
        raise SystemExit(f"ax_add({a}, {b}) returned {result}, expected {expected}")
    print(f"Python: ax_add({a}, {b}) = {result}")
