"""The syntax that proof_fuzz.py and ownership_fuzz.py write for vectors, maps and text.

Only the spelling belongs here. After a change of the language, change it here, and then
the declarations PRELUDE, COMMON and KINDS at the start of the two scripts.
"""

NEW_VECTOR = "[]"
NEW_MAPS = {"u64": "Map<u64, u64>.new()", "str": "Map<str, u64>.new()", "plain": "Map.new()"}
# The first input to run. Rust has no arguments for the program, so a number takes its place.
START = "Io.arg(1).parse_u64().unwrap_or(0)"
# Numbers that the methods of a text give for the numbers @.
TEXT_USES = [
    '"abcab".byte_at_or(@, @)',
    '"abcab".slice(@, @).len()',
    'bit("abcab".slice_eq(@, @, "ab"))',
    'bit("abcab".slices_eq(@, @, @, @))',
    '"ab1".slice(@, 3).parse_u64().unwrap_or(@)',
    '"abcab".find_byte(97 + @ % 3, @).unwrap_or(@)',
    'bit("abcab".slice(@, 5) == "ab")',
    'bit("abcab".slice(0, @) != "ab".slice(0, @))',
    '"abcab".byte_at(@ % 6)',
]


def element(vector, index):
    return f"{vector}[{index}]"


def is_element(text):
    return "[" in text


def store(vector, index, value):
    return f"{vector}[{index}] = {value};"


def update(vector, index, operator, value):
    return f"{vector}[{index}] {operator}= {value};"


def move(target, source):
    """`target` is a variable, or a new one with `let`."""
    return f"{target} = take {source};"


def append(vector, value):
    return f"{vector}.push({value});"


def appends(line):
    return ".push(" in line
