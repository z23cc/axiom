"""The syntax that proof_fuzz.py and ownership_fuzz.py write for vectors, maps and text.

Only the spelling belongs here. After a change of the language, change it here, and then
the declarations PRELUDE, COMMON and KINDS at the start of the two scripts.
"""

NEW_VECTOR = "Vec.new()"
NEW_MAPS = {"u64": "Map<u64, u64>.new()", "str": "Map<str, u64>.new()", "plain": "Map.new()"}
# The first input to run. Rust has no arguments for the program, so a number takes its place.
START = "Str.to_u64(Io.arg(1))"


def element(vector, index):
    """One of the two ways to read an element. The other one is `vector[index]`."""
    return f"{vector}.get({index})"


def is_element(text):
    return ".get(" in text


def store(vector, index, value):
    return f"{vector}.set({index}, {value});"


def append(vector, value):
    return f"{vector}.push({value});"


def appends(line):
    return ".push(" in line
