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


class FrameResult(ctypes.Structure):
    _fields_ = [
        ("is_ok", ctypes.c_bool),
        ("ok", ctypes.c_uint64),
        ("err", ctypes.c_uint64),
    ]


lib.ax_frame.argtypes = [ctypes.c_void_p, ctypes.c_uint64, ctypes.POINTER(FrameResult)]
lib.ax_frame.restype = None
for packet, valid, expected in [(b"\x02\0\xff", True, 2), (b"\x02\0", False, 2), (b"", False, 0)]:
    out = FrameResult()
    lib.ax_frame(packet, len(packet), ctypes.byref(out))
    if out.is_ok != valid or (out.ok if valid else out.err) != expected:
        raise AssertionError((packet, out.is_ok, out.ok, out.err))
