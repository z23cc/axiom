"""Exercise the generated component through Wasmtime's canonical ABI."""
import sys
from dataclasses import dataclass

from wasmtime import Engine, Store
from wasmtime.component import Component, Linker, Record, Variant

engine = Engine()
store = Store(engine)
instance = Linker(engine).instantiate(store, Component.from_file(engine, sys.argv[1]))


def call(name, *args):
    func = instance.get_func(store, name)
    assert func is not None, name
    result = func(store, *args)
    func.post_return(store)
    return result


@dataclass
class Point(Record):
    x: int
    active: bool
    scale: float


assert call("ax-read", b"\x01\x00\xff", "é") == 3255
assert call("ax-read", b"", "a\0b") == 3
assert call("ax-read", b"", "") == 0
assert call("ax-read", b"\x00", "é") == 1000

point = Point(-9007199254740995, True, 0.25)
shifted = call("ax-shift", point)
assert (shifted.x, shifted.active, shifted.scale) == (-9007199254740994, False, 0.5)

assert call("ax-adjust", Variant("ok", -43)) == Variant("ok", -42)
assert call("ax-adjust", Variant("err", 2**64 - 1)) == Variant("err", 2**64 - 2)
assert call("ax-adjust", Variant("err", 0)) == Variant("ok", 42)

assert call("ax-try-shift", point) == shifted
assert call("ax-try-shift", 7) == 7
assert call("ax-word", 2**64 - 1) == 2**64 - 1
