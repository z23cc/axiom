"""Run the verified inventory example with the Wasmtime Component API."""

import sys

from wasmtime import Engine, Store
from wasmtime.component import Component, Linker

engine = Engine()
store = Store(engine)
instance = Linker(engine).instantiate(store, Component.from_file(engine, sys.argv[1]))
remaining = instance.get_func(store, "remaining")
if remaining is None or instance.get_func(store, "main") is not None:
    raise RuntimeError("unexpected component exports")

for available, requested in [(50, 8), (50, 51), (0, 0), (2**64 - 1, 1)]:
    result = remaining(store, available, requested)
    remaining.post_return(store)
    expected = available - requested if requested <= available else available
    if result != expected:
        raise AssertionError((available, requested, result, expected))
    print(f"remaining({available}, {requested}) = {result}")
