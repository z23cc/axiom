#!/usr/bin/env python3
"""Attack the prover and the LLVM backend of the bootstrap compiler with random programs.

For each random function the script

* runs it on a few inputs with the bootstrap compiler and with the Rust interpreter, which must
  print the same values and stop at the same input,
* takes an input with the result y, restricts `requires` to it or to a range around it, and asks
  for a proof that the result is not y. Such a proof is false,
* asks for a proof of `true` for an input that stops the program. Such a proof is false too,
* asks for proofs of random contracts, and runs each proved one on other inputs,
* asks for proofs that calls meet a random `requires`, and runs each proved one too.

A case depends only on --seed and its number, so `--only N` repeats it. Programs with a finding
stay in the folder --keep. Exit code 1 means that there is at least one finding.

    python3 bench/selfhost/proof_fuzz.py target/debug/axiom target/bootstrap/axiomc
"""

import argparse
import collections
import concurrent.futures
import os
import random
import re
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from fuzz_syntax import NEW_MAPS, NEW_VECTOR, START, append, appends, element, is_element, move, store, update

ROOT = Path(__file__).resolve().parents[2]
U64 = 2**64
SMALL = [0, 1, 1, 2, 2, 3, 3, 4, 5, 7, 9]
EDGES = [2**32, 2**63 - 1, 2**63, U64 - 2, U64 - 1, U64 - 1]
ROWS = 2
COUNT = re.compile(r"(\w+)\.filter\(\|e\| (.*?)\)\.count\(\)")
CLAUSES = re.compile(r" (invariant|decreases) \{.*\} \{$")
PRELUDE = """\
@server durable table T { a: u64, n: u64 }
@server durable table W { a: u64 }
struct S { a: u64, b: u64 }
struct N { s: S, c: u64 }
struct E { c: u64 }
struct F { a: u64 }
typestate D { On { a: u64, b: u64 }, Off { a: u64 }, End { a: u64, b: u64 } }
fn stop(z: u64) -> u64 { 1 / z }
"""
TYPES = {
    "U": "u64",
    "I": "i64",
    "B": "bool",
    "S": "S",
    "N": "N",
    "O": "Option<S>",
    "R": "Result<S, E>",
    "V": "Vec<u64>",
    "K": "Key<T>",
    "D": "D<On>",
    "G": "D<End>",
    "X": "D<End> | D<Off>",
}


class Function:
    def __init__(self, name):
        self.name = name
        self.params = []  # (name, type, taken), where `taken` can also be "mut"
        self.ret = "U"
        self.table = False
        self.body = []
        self.requires = []
        self.ensures = []
        self.bounds = {}
        self.small = False

    def has(self, ty):
        return any(t == ty for _, t, _ in self.params)

    def text(self, requires=None, ensures=None, checked=False):
        params = ", ".join(
            f"{'mut ' if taken == 'mut' else 'take ' if taken or ty == 'D' else ''}{name}: {TYPES[ty]}"
            for name, ty, taken in self.params
        )
        lines = [f"fn {self.name}({params}) -> {TYPES[self.ret]}"]
        if self.table:
            lines.append("    uses { T, W }")
        if requires:
            lines.append(f"    requires {{ {', '.join(requires)} }}")
        if ensures:
            lines.append(f"    ensures |r| {{ {', '.join(ensures)} }}")
        lines.append("{")
        if checked:
            # The same contract as a statement. It holds in a caller with a proof.
            lines += [
                f"    if !({c}) {{ let _stop = stop(0); }}" for c in self.requires
            ]
        body = self.body
        if checked and self.ensures:
            lines += [line for text in body for line in self.check_invariant(text)]
            body = []
        elif checked or not ensures:
            # A clause of a loop asks for a proof, and the program has to run without one.
            body = [CLAUSES.sub(" {", line) for line in body]
        return "\n".join(lines + body + ["}"]) + "\n"

    @staticmethod
    def check_invariant(line):
        """A loop that stops the program where its invariant does not hold."""
        yield CLAUSES.sub(" {", line)
        found = re.search(r" invariant \{ (.*?) \}", line)
        for fact in found.group(1).split(", ") if found else []:
            if "old(" in fact or ".filter(" in fact:
                continue
            yield f"    if !({fact}) {{ let _stop = stop(0); }}"


def predicate(rng, fn):
    """A condition on an element `e`. Similar ones must not become one count."""
    names = [name for name, ty, _ in fn.params if ty == "U"]

    def part():
        other = rng.choice(names * 2 + [str(rng.choice(SMALL))])
        sides = ["e", other] if rng.random() < 0.7 else [other, "e"]
        return f" {rng.choice(['==', '==', '!=', '<', '<=', '>', '>='])} ".join(sides)

    if rng.random() < 0.7:
        return part()
    return f"{part()} {rng.choice(['&&', '||'])} {part()}"


def counted(text, items, names):
    """The value of a count, with the parameters in `names`."""
    test = text.replace("&&", "and").replace("||", "or")
    return sum(bool(eval(test, {}, {**names, "e": item})) for item in items)


class Generator:
    """Writes functions. A scope is a list of (name, type, can be assigned)."""

    def __init__(self, rng):
        self.rng = rng
        self.names = 0
        self.helpers = []

    def fresh(self, prefix="x"):
        self.names += 1
        return f"{prefix}{self.names}"

    def chance(self, p):
        return self.rng.random() < p

    def number(self):
        return self.rng.choice(EDGES if self.chance(0.1) else SMALL)

    def pick(self, scope, ty, assigned=False):
        names = [n for n, t, m in scope if t == ty and (m or not assigned)]
        return self.rng.choice(names) if names else None

    def value(self, ty, scope, depth):
        return getattr(self, f"value_{ty}")(scope, depth)

    def call(self, ty, scope, depth):
        found = [h for h in self.helpers if h.ret == ty and not h.has("D")]
        if not found or self.in_loop_condition:
            return None
        helper = self.rng.choice(found)
        args = []
        for _, param, taken in helper.params:
            if param == "V":
                vector = None if taken else self.pick(scope, "V")
                if vector is None:
                    return None
                args.append(vector)
            else:
                args.append(self.value(param, scope, depth - 1))
        return f"{helper.name}({', '.join(args)})"

    def value_U(self, scope, depth):
        rng = self.rng
        if depth <= 0 or self.chance(0.25):
            options = [str(self.number())]
            name = self.pick(scope, "U")
            if name:
                options += [name] * 5
            record = self.pick(scope, "S")
            if record:
                options += [f"{record}.{rng.choice('ab')}"] * 3
            nested = self.pick(scope, "N")
            if nested:
                options += [f"{nested}.{rng.choice(['s.a', 's.b', 'c'])}"] * 3
            state = self.pick(scope, self.rng.choice("DG"))
            if state:
                options += [f"{state}.{rng.choice('ab')}"] * 3
            closed = self.pick(scope, "F")
            if closed:
                options += [f"{closed}.a"] * 4
            vector = self.pick(scope, "V")
            if vector:
                options += [f"{vector}.len()"]
            if self.visits and self.chance(0.4):
                index, vector = rng.choice(self.visits)
                if any(n == vector for n, _, _ in scope) and any(n == index for n, _, _ in scope):
                    return f"{vector}[{index}]"
            return rng.choice(options)
        kind = rng.randrange(20)
        if kind < 8:
            op = rng.choice(["+", "+", "-", "*", "/", "%", "+%", "-%"])
            left, right = self.value_U(scope, depth - 1), self.value_U(scope, depth - 1)
            return f"({left} {op} {right})"
        if kind < 11:
            vector = self.pick(scope, "V")
            if vector:
                index = self.value_U(scope, depth - 1)
                if self.chance(0.5):
                    index = f"({index} % {vector}.len())"
                return (
                    element(vector, index)
                    if self.chance(0.7)
                    else f"{vector}.get({index}).unwrap_or({self.value_U(scope, 0)})"
                )
        elif kind < 13:
            return (
                f"(if {self.value_B(scope, depth - 1)} {{ {self.value_U(scope, depth - 1)} }} "
                f"else {{ {self.value_U(scope, depth - 1)} }})"
            )
        elif kind < 15:
            return self.match("U", scope, depth) or str(self.number())
        elif kind < 17 and self.table:
            return self.cell(scope, depth)
        else:
            call = self.call("U", scope, depth)
            if call:
                return call
        return self.value_U(scope, depth - 1)

    def key(self, scope, depth, table="T"):
        key = self.pick(scope, "K")
        if key and table == "T" and self.chance(0.7):
            return key
        if self.chance(0.4):
            return str(self.rng.randrange(ROWS))
        return f"{self.value_U(scope, depth - 1)} % {table}.len()"

    def cell(self, scope, depth):
        table, column = self.rng.choice([("T", "a"), ("T", "n"), ("W", "a")])
        return f"{table}[{self.key(scope, depth, table)}].{column}"

    def match(self, ty, scope, depth):
        union = self.pick(scope, "X")
        if union and self.chance(0.6):
            name = self.fresh("p")
            arms = [
                f"D.{state} as {name} => {self.value(ty, scope + [(name, kind, False)], depth - 1)}"
                for state, kind in (("End", "G"), ("Off", "F"))
            ]
        elif self.exotic and self.chance(0.5):
            subject = self.value_U(scope, 0)
            values = self.rng.sample([0, 1, 2, 3, 4, 5], 3)
            arms = [
                f"{values[0]} | {values[1]} => {self.value(ty, scope, depth - 1)}",
                f"{values[2]} => {self.value(ty, scope, depth - 1)}",
                f"_ => {self.value(ty, scope, depth - 1)}",
            ]
            return f"(match {subject} {{ {', '.join(arms)} }})"
        elif self.chance(0.5):
            union = None
            subject = self.pick(scope, "O") or self.call("O", scope, depth)
            if subject is None:
                return None
            name = self.fresh("p")
            some = self.value(ty, scope + [(name, "S", False)], depth - 1)
            arms = [f"Some({name}) => {some}", f"None => {self.value(ty, scope, depth - 1)}"]
        else:
            union = None
            subject = self.pick(scope, "R") or self.call("R", scope, depth)
            if subject is None:
                return None
            name = self.fresh("p")
            good = self.value(ty, scope + [(name, "S", False)], depth - 1)
            bad = f"{name}.c" if ty == "U" else self.value(ty, scope, depth - 1)
            arms = [f"Ok({name}) => {good}", f"Err({name}) => {bad}"]
        if self.chance(0.3):
            arms.reverse()
        return f"(match {union or subject} {{ {', '.join(arms)} }})"

    def value_I(self, scope, depth):
        name = self.pick(scope, "I")
        if name is None or self.chance(0.15):
            value = self.rng.choice([-(2**63), 2**63 - 1]) if self.chance(0.15) else 0
            return literal("I", value or self.rng.randrange(-5, 6))
        if depth <= 0 or self.chance(0.3):
            return name
        kind = self.rng.randrange(20)
        if kind == 0:
            return f"(-{name})"
        if kind < 3:
            return self.call("I", scope, depth) or name
        # The type of the left operand is the one of the operation.
        op = self.rng.choice("+-" if self.chance(0.5) else "*/%")
        left = name if self.chance(0.6) else f"({name} - {self.value_I(scope, depth - 1)})"
        return f"({left} {op} {self.value_I(scope, depth - 1)})"

    def value_B(self, scope, depth):
        name = self.pick(scope, "B")
        if name and self.chance(0.25):
            return name
        if depth <= 0:
            return f"{self.value_U(scope, 0)} {self.compare()} {self.value_U(scope, 0)}"
        kind = self.rng.randrange(14)
        vector = self.pick(scope, "V")
        if kind > 11 and vector:
            # The left operand can make the right one defined, or do the opposite.
            index, length = self.value_U(scope, 0), f"{vector}.len()"
            if self.chance(0.7):
                guard, op = self.rng.choice(
                    [(f"{index} < {length}", "&&"), (f"{index} >= {length}", "||")]
                )
            else:
                guard, op = f"{index} {self.compare()} {length}", self.rng.choice(["&&", "||"])
            return f"({guard} {op} {vector}[{index}] {self.compare()} {self.value_U(scope, 0)})"
        if kind < 3:
            op = self.rng.choice(["&&", "||"])
            return f"({self.value_B(scope, depth - 1)} {op} {self.value_B(scope, depth - 1)})"
        if kind == 3:
            return f"!({self.value_B(scope, depth - 1)})"
        if kind == 4 and self.pick(scope, "I"):
            return f"({self.pick(scope, 'I')} {self.compare()} {self.value_I(scope, depth - 1)})"
        if kind == 5:
            return self.match("B", scope, depth) or "true"
        if kind == 6:
            vector = self.pick(scope, "V")
            borrowed = vector if vector in self.borrowed else None
            if borrowed:
                return self.query(borrowed, scope)
        if kind == 7:
            return f"(({self.value_B(scope, depth - 1)}) {self.rng.choice(['==', '!='])} ({self.value_B(scope, depth - 1)}))"
        if kind == 8:
            call = self.call("B", scope, depth)
            if call:
                return call
        return f"({self.value_U(scope, depth - 1)} {self.compare()} {self.value_U(scope, depth - 1)})"

    def query(self, vector, scope):
        if self.chance(0.3):
            return f"{vector}.contains({self.value_U(scope, 0)})"
        k = self.fresh("k")
        what = self.rng.choice(
            [
                f"{element(vector, k)} {self.compare()} {self.value_U(scope, 0)}",
                f"{vector}[{k}] {self.compare()} {k}",
                f"{k} {self.compare()} {self.value_U(scope, 0)}",
            ]
        )
        start = self.rng.choice(["0", "0", "1", self.value_U(scope, 0)])
        end = self.rng.choice([f"{vector}.len()"] * 3 + [self.value_U(scope, 0)])
        return f"({start}..{end}).{self.rng.choice(['all', 'any'])}(|{k}| {what})"

    def compare(self):
        return self.rng.choice(["==", "!=", "<", "<=", ">", ">="])

    def value_S(self, scope, depth):
        name = self.pick(scope, "S")
        if name and self.chance(0.4):
            return name
        call = self.call("S", scope, depth) if self.chance(0.3) else None
        if call:
            return call
        fields = [f"{f}: {self.value_U(scope, depth - 1)}" for f in "ab"]
        self.rng.shuffle(fields)
        return f"new S {{ {', '.join(fields)} }}"

    def value_N(self, scope, depth):
        name = self.pick(scope, "N")
        if name and self.chance(0.4):
            return name
        fields = [
            f"s: {self.value_S(scope, depth - 1)}",
            f"c: {self.value_U(scope, depth - 1)}",
        ]
        self.rng.shuffle(fields)
        return f"new N {{ {', '.join(fields)} }}"

    def value_O(self, scope, depth):
        name = self.pick(scope, "O")
        if name and self.chance(0.4):
            return name
        call = self.call("O", scope, depth) if self.chance(0.3) else None
        if call:
            return call
        return "None" if self.chance(0.3) else f"Some({self.value_S(scope, depth - 1)})"

    def value_R(self, scope, depth):
        call = self.call("R", scope, depth) if self.chance(0.3) else None
        if call:
            return call
        if self.chance(0.35):
            return f"Err(new E {{ c: {self.value_U(scope, depth - 1)} }})"
        return f"Ok({self.value_S(scope, depth - 1)})"

    def value_V(self, scope, depth):
        return self.taken

    def value_K(self, scope, depth):
        return self.pick(scope, "K")

    def value_D(self, scope, depth):
        return f"new D.On {{ a: {self.value_U(scope, depth - 1)}, b: {self.value_U(scope, depth - 1)} }}"

    def value_G(self, scope, depth):
        """The state that the function has moves into the new one."""
        first = self.value_U(scope, depth - 1)
        if self.state:
            first = f"({self.state}.{self.rng.choice('ab')} {self.rng.choice(['+', '-', '+%'])} {first})"
        return f"new D.End {{ a: {first}, b: {self.value_U(scope, depth - 1)} }}"

    def value_X(self, scope, depth):
        value = self.value_G(scope, depth)
        if self.chance(0.5):
            return value
        return re.sub(r"D\.End (\{.*), b: .* \}$", r"D.Off \1 }", value)

    def transition(self, scope, pad):
        """A helper takes a state, which ends its name here."""
        found = [h for h in self.helpers if h.has("D")]
        if not found:
            return []
        helper, lines = self.rng.choice(found), []
        args = [None if ty == "D" else self.value(ty, scope, 1) for _, ty, _ in helper.params]
        if None in [a for a, (_, ty, _) in zip(args, helper.params) if ty != "D"]:
            return []
        state = self.state
        if state is None:
            state = self.fresh("d")
            lines.append(f"{pad}let {state} = {self.value_D(scope, 1)};")
        elif any(re.search(rf"\b{state}\b", a) for a in args if a):
            return []
        args = [a or f"take {state}" for a in args]
        name = self.fresh("d")
        lines.append(f"{pad}let {name} = {helper.name}({', '.join(args)});")
        scope[:] = [v for v in scope if v[0] != state] + [(name, helper.ret, False)]
        self.state = None
        return lines

    def block(self, scope, depth, indent, loops):
        scope = list(scope)
        lines = []
        for _ in range(self.rng.randrange(1, 4)):
            lines += self.statement(scope, depth, indent, loops)
        return lines

    def statement(self, scope, depth, indent, loops):
        rng = self.rng
        pad = "    " * indent
        kind = rng.randrange(31)
        if indent == 1 and self.chance(0.15):
            lines = self.transition(scope, pad)
            if lines:
                return lines
        if self.ret == "R" and loops == 0 and self.chance(0.2):
            kind = 28
        if self.taken and self.chance(0.2):
            return self.change(scope, pad, loops)
        if kind < 7:
            ty = rng.choice("UUUUIBSNO")
            name = self.fresh()
            mutable = self.chance(0.6)
            # A new variable can hide one of the same function.
            olds = [n for n, t, m in scope if t == ty and not m and n.startswith("x")]
            if indent > 1 and olds and self.chance(0.15):
                name = rng.choice(olds)
            annotation = f": {TYPES[ty]}"
            line = f"{pad}let {'mut ' if mutable else ''}{name}{annotation} = {self.value(ty, scope, 2)};"
            scope[:] = [v for v in scope if v[0] != name] + [(name, ty, mutable)]
            return [line]
        if kind < 14:
            ty = rng.choice("UUUUIBSNO")
            name = self.pick(scope, ty, assigned=True)
            if name:
                op = "="
                if ty == "U" and self.chance(0.6):
                    op = rng.choice(["+=", "-=", "*=", "+%=", "+="])
                elif ty == "I" and self.chance(0.5):
                    op = rng.choice(["+=", "-="])
                return [f"{pad}{name} {op} {self.value(ty, scope, 2)};"]
        elif kind < 18 and depth > 0:
            lines = [f"{pad}if {self.value_B(scope, 2)} {{"]
            lines += self.block(scope, depth - 1, indent + 1, loops)
            if self.chance(0.6):
                lines.append(f"{pad}}} else {{")
                lines += self.block(scope, depth - 1, indent + 1, loops)
            return lines + [f"{pad}}}"]
        elif kind < 20 and depth > 0 and not self.linear:
            condition = self.value_B(scope, 1)
            result = self.value(self.ret, scope, 1)
            return [f"{pad}if {condition} {{ return {result}; }}"]
        elif kind < 22 and depth > 0 and loops < 2:
            return self.loop(scope, depth, indent, loops)
        elif kind < 25 and self.taken:
            return self.change(scope, pad, loops)
        elif kind < 28 and self.table:
            op = rng.choice(["=", "=", "+=", "-=", "+%="])
            if op == "=":
                return [f"{pad}{self.cell(scope, 1)} = {self.value_U(scope, 2)};"]
            # Rust wants a name for a key and a value here.
            table, column = rng.choice([("T", "a"), ("T", "n"), ("W", "a")])
            key, value = self.fresh("x"), self.fresh("x")
            lines = [
                f"{pad}let {key} = {self.key(scope, 1, table)};",
                f"{pad}let {value} = {self.value_U(scope, 2)};",
                f"{pad}{table}[{key}].{column} {op} {value};",
            ]
            scope += [(key, "U", False), (value, "U", False)]
            return lines
        elif kind == 27 and self.chance(0.5):
            name = self.pick(scope, "S", assigned=True)
            if name:
                return [f"{pad}{name}.{rng.choice('ab')} = {self.value_U(scope, 2)};"]
        elif kind > 28 and self.taken and indent == 1:
            found = [
                h for h in self.helpers
                if any(taken for _, _, taken in h.params) and (h.ret == "V" or self.ret != "V") and not h.has("D")
            ]
            if found:
                helper = rng.choice(found)
                args = [
                    f"take {self.taken}" if ty == "V" else self.value(ty, scope, 1)
                    for _, ty, _ in helper.params
                ]
                if None in args:
                    return []
                old, self.taken = self.taken, self.fresh("w")
                if not any(re.search(rf"\b{old}\b", a) for a in args if not a.startswith("take ")):
                    scope[:] = [v for v in scope if v[0] != old] + [(self.taken, helper.ret, False)]
                    if helper.ret != "V":
                        name, self.taken = self.taken, None
                        return [f"{pad}let {name} = {helper.name}({', '.join(args)});"]
                    return [f"{pad}let mut {self.taken} = {helper.name}({', '.join(args)});"]
                self.taken = old
        elif kind == 28 and self.ret == "R" and loops == 0:
            call = self.call("R", scope, 2)
            if call:
                name = self.fresh()
                scope.append((name, "S", False))
                return [f"{pad}let {name} = {call}?;"]
        return []

    def change(self, scope, pad, loops):
        if (loops == 0 or self.can_push) and self.chance(0.4):
            return [pad + append(self.taken, self.value_U(scope, 2))]
        index = self.value_U(scope, 1)
        visits = [i for i, v in self.visits if v == self.taken and i in [n for n, _, _ in scope]]
        if visits and self.chance(0.6):
            index = self.rng.choice(visits)
        elif self.chance(0.7):
            index = f"{index} % {self.taken}.len()"
        return [pad + store(self.taken, index, self.value_U(scope, 2))]

    def range_loop(self, scope, depth, indent, loops):
        """Without a proof, but with the same result as in Rust."""
        i = self.fresh("i")
        pad = "    " * indent
        kind, ends, lines = "U", [f"{self.value_U(scope, 0)} % 5" for _ in range(2)], []
        if self.chance(0.4):
            kind, ends = "I", [self.fresh("x") for _ in range(2)]
            lines = [f"{pad}let {x}: i64 = {literal('I', self.rng.randrange(-3, 4))};" for x in ends]
        old, self.can_push = self.can_push, self.can_push or loops == 0
        body = self.block(scope + [(i, kind, False)], depth - 1, indent + 1, loops + 1)
        self.can_push = old
        if self.chance(0.4):
            leave = self.rng.choice(["break", "continue"])
            body.insert(self.rng.randrange(2) * len(body), f"{pad}    if {self.value_B(scope + [(i, kind, False)], 1)} {{ {leave}; }}")
        return [*lines, f"{pad}for {i} in {ends[0]}..{ends[1]} {{", *body, f"{pad}}}"]

    def loop(self, scope, depth, indent, loops):
        rng = self.rng
        if self.exotic and self.chance(0.5):
            return self.range_loop(scope, depth, indent, loops)
        pad = "    " * indent
        i = self.fresh("i")
        down = self.chance(0.2)
        limit = str(rng.randrange(0, 5))
        bound = self.pick(scope, "U")
        vector = self.pick(scope, "V")
        if vector and self.chance(0.4):
            limit = f"{vector}.len()"
        elif bound and self.chance(0.5) and not any(
            n == bound and m for n, _, m in scope
        ):
            limit = bound
        # A loop up to the length would never end if it pushed.
        outer = self.can_push, self.visits
        self.can_push = limit.isdigit() and (loops == 0 or self.can_push)
        if vector and limit == f"{vector}.len()" and not down:
            self.visits = self.visits + [(i, vector)]
        clauses = []
        if down:
            first, condition, step = limit, f"{i} > 0", f"{i} -= 1;"
            measure, fact = i, f"{i} <= {limit}"
        else:
            first, condition, step = "0", f"{i} < {limit}", f"{i} += 1;"
            measure, fact = f"{limit} - {i}", f"{i} <= {limit}"
        if self.chance(0.3):
            clauses.append(f"decreases {{ {measure} }}")
        total, start = None, rng.choice([0, 0, 1, 3])
        if self.chance(0.4):
            # A wrong invariant is often one that only the first iteration meets.
            total = self.fresh("x")
            scope.append((total, "U", True))
        if self.chance(0.45):
            facts = [fact]
            if total and self.chance(0.7):
                facts.append(f"{total} {rng.choice(['==', '<=', '>=', '<'])} {rng.choice([start, start, i, limit])}")
            name = self.pick(scope, "U", assigned=True)
            if name and self.chance(0.6):
                facts.append(f"{name} {self.compare()} {rng.choice([i, limit, '0', '3'])}")
            if self.taken and self.chance(0.7):
                facts += self.vector_facts(i)
            if self.table and self.chance(0.6):
                key = self.pick(scope, "K") or str(rng.randrange(ROWS))
                cell = f"T[{key}].{rng.choice('an')}"
                facts.append(f"{cell} {rng.choice(['==', '==', '<=', '>='])} {rng.choice([f'old({cell})', f'old({cell})', i, '0', limit])}")
            clauses.append(f"invariant {{ {', '.join(facts)} }}")
        rng.shuffle(clauses)
        inner = list(scope) + [(i, "U", False)]
        body = self.block(inner, depth - 1, indent + 1, loops + 1)
        if total:
            body.append(f"{pad}    {total} {rng.choice(['+=', '+=', '='])} {self.value_U(inner, 1)};")
        if self.taken and self.chance(0.4):
            body += self.change(inner, f"{pad}    ", loops + 1)
        if self.exotic and self.chance(0.4):
            body.insert(0, f"{pad}    if {self.value_B(inner, 1)} {{ break; }}")
        self.can_push, self.visits = outer
        step = f"{pad}    {step}"
        if down and self.chance(0.5):
            body.insert(0, step)
        else:
            body.append(step)
        lines = [
            *([f"{pad}let mut {total}: u64 = {start};"] if total else []),
            f"{pad}let mut {i}: u64 = {first};",
            " ".join([f"{pad}while {condition}"] + clauses) + " {",
        ]
        scope.append((i, "U", False))
        return lines + body + [f"{pad}}}"]

    def vector_facts(self, i):
        v, rng = self.taken, self.rng
        item = f"{v}[k] {self.compare()} {rng.choice(['k', '0', '3', i])}"
        facts = [f"{v}.len() {rng.choice(['>', '>=', '=='])} {rng.choice([i, '0', '1', '2'])}"]
        if self.chance(0.4):
            count = f"{v}.filter(|e| {predicate(rng, self.fn)}).count()"
            other = f"old({count})" if v.startswith("v") else rng.choice(["0", i])
            facts.append(f"{count} {rng.choice(['==', '==', '<=', '>='])} {other}")
        if self.chance(0.5):
            facts.append(f"(0..{rng.choice([i, f'{v}.len()'])}).all(|k| k >= {v}.len() || {item})")
        if v.startswith("v") and self.chance(0.6):
            facts.append(
                rng.choice(
                    [
                        f"{v}.len() == old({v}.len())",
                        f"({i}..old({v}.len())).all(|k| k >= {v}.len() || {v}[k] == old({v}[k]))",
                    ]
                )
            )
        return facts

    def function(self, name, helper):
        rng = self.rng
        fn = self.fn = Function(name)
        self.exotic = self.chance(0.1)
        self.can_push = False
        self.visits = []
        self.state = None
        self.in_loop_condition = False
        self.taken = None
        self.borrowed = set()
        self.table = fn.table = not helper and self.chance(0.3)
        rets = "UUUIBSORRVVGX" if helper else "UUUUIBSNORRVVVGX"
        fn.ret = rng.choice(rets + "".join(h.ret * 3 for h in self.helpers if h.ret in "RVGX"))
        scope = []
        self.linear = fn.ret in "GX"
        if self.linear:
            self.state = self.fresh("d")
            fn.params.append((self.state, "D", False))
            scope.append((self.state, "D", False))
        if self.table:
            for _ in range(rng.randrange(0, 3)):
                param = self.fresh("q")
                fn.params.append((param, "K", False))
                scope.append((param, "K", False))
        for _ in range(rng.randrange(1, 4)):
            ty = rng.choice("UUUUIBSNO")
            param = self.fresh("a")
            fn.params.append((param, ty, False))
            scope.append((param, ty, False))
        if fn.ret == "V" or self.chance(0.3):
            param = self.fresh("v")
            new = fn.ret == "V" and self.chance(0.3)
            taken = not new and (fn.ret == "V" or self.chance(0.4))
            fn.params.append((param, "V", taken))
            scope.append((param, "V", False))
            if taken:
                self.taken = param
            else:
                self.borrowed.add(param)
            if new:
                self.taken = self.fresh("w")
                scope.append((self.taken, "V", False))
                fn.body.append(f"    let mut {self.taken}: Vec<u64> = {NEW_VECTOR};")
        self.ret = fn.ret
        for _ in range(rng.randrange(0, 3) if helper else rng.randrange(1, 6)):
            fn.body += self.statement(scope, 1 if helper else 2, 1, 0)
        fn.body.append(f"    {self.value(fn.ret, scope, 2)}")
        return fn


class Small(Generator):
    """Short functions without other code, so that most true contracts have a proof."""

    def start(self, name, ret, params):
        fn = self.fn = Function(name)
        fn.ret, fn.params = ret, [(self.fresh(ty.lower()), ty, ty == "V") for ty in params]
        fn.small = True
        return fn, [n for n, ty, _ in fn.params if ty == "U"]

    def item(self, vector, numbers):
        rng = self.rng
        kind = rng.randrange(6)
        if kind == 0:
            return element(vector, self.place(vector))
        return rng.choice(numbers) if kind < 4 else str(rng.choice(SMALL))

    def place(self, vector):
        return self.rng.choice(["0", "0", "1", "2", f"{vector}.len() - 1"])

    def changes(self, vector, numbers, pad, counter=None):
        rng = self.rng
        kind = rng.randrange(9)
        at = counter if counter and rng.random() < 0.8 else self.place(vector)
        item = counter if counter and rng.random() < 0.3 else self.item(vector, numbers)
        if kind > 6 and not vector.startswith("b"):
            # The variable gets another vector, or its own one back.
            if counter or rng.random() < 0.3:
                return [f"{pad}{vector} = [{item}, {rng.choice(numbers)}];"]
            new = f"{vector} = [{rng.choice(numbers)}, {rng.choice(SMALL)}];"
            old = self.fresh("m")
            lines = [move(f"let mut {old}", vector), new, *([store(old, self.place(old), item)] if rng.random() < 0.4 else [])]
            return [pad + line for line in [*lines, *([move(vector, old)] if rng.random() < 0.6 else [])]]
        if kind > 4:
            return [pad + update(vector, at, rng.choice(["+", "+", "+%", "-", "*"]), item)]
        if kind < 2:
            return [pad + (append(vector, item) if rng.random() < 0.6 else f"{vector}.pop();")]
        if kind < 4:
            return [pad + store(vector, at, item)]
        old, other = self.fresh("t"), self.place(vector)
        return [
            f"{pad}let {old} = {element(vector, at)};",
            pad + store(vector, at, element(vector, other)),
            pad + store(vector, other, old if rng.random() < 0.8 else item),
        ]

    def vector_loop(self, vector, numbers, entry):
        """`entry` is false for a vector that did not exist at the start."""
        rng = self.rng
        i = self.fresh("i")
        body = self.changes(vector, numbers, "        ", i)
        limit = str(rng.randrange(1, 4))
        if rng.random() < 0.5 and not any(appends(line) for line in body):
            limit = f"{vector}.len()"
        if rng.random() < 0.3:
            body = [f"        if {rng.choice([i, *numbers])} {self.compare()} {rng.choice(SMALL)} {{", *body, "        }"]
        facts = [f"{i} <= {limit}"]
        for _ in range(rng.randrange(1, 4)):
            k = rng.randrange(4)
            count = f"{vector}.filter(|e| {predicate(rng, self.fn)}).count()"
            if k == 0:
                left = f"{vector}.len()"
            elif k < 3:
                left = count
            else:
                end = rng.choice([i, f"{vector}.len()"])
                value = rng.choice([*numbers, i, "k", *([f"old({vector}[k])"] if entry else [])])
                facts.append(f"(0..{end}).all(|k| {vector}[k] {self.compare()} {value})")
                continue
            right = f"old({left})" if entry else rng.choice(["0", "0", i])
            if entry and rng.random() < 0.3:
                right += f" + {i}"
            facts.append(f"{left} {rng.choice(['==', '==', '==', '<=', '>='])} {right}")
        return [
            f"    let mut {i}: u64 = 0;",
            f"    while {i} < {limit} invariant {{ {', '.join(facts)} }} {{",
            *body, f"        {i} += 1;", "    }",
        ]

    def vectors(self, name):
        """The history of one vector, which the counts follow."""
        rng = self.rng
        fn, numbers = self.start(name, "V", rng.choice(["VU", "VUU", "UU"]))
        vector = fn.params[0][0]
        entry = vector.startswith("v")
        if not entry:
            vector = self.fresh("w")
            fn.body.append(f"    let mut {vector}: Vec<u64> = {NEW_VECTOR};")
        for _ in range(rng.randrange(1, 4)):
            helper = rng.choice(self.helpers) if self.helpers else None
            if helper and rng.random() < 0.4:
                args = [f"take {vector}" if ty == "V" else rng.choice(numbers) for _, ty, _ in helper.params]
                vector, entry = self.fresh("w"), False
                fn.body.append(f"    let mut {vector} = {helper.name}({', '.join(args)});")
            elif rng.random() < 0.3:
                fn.body += self.vector_loop(vector, numbers, entry)
            else:
                fn.body += self.changes(vector, numbers, "    ")
        fn.body.append(f"    {vector}")
        return fn

    def loop_only(self, name):
        """One loop, where some invariants hold only at its start."""
        rng = self.rng
        fn, (n, m) = self.start(name, "U", "UU")
        start, limit = rng.choice([0, 0, 1, 3]), rng.choice([n, "2", "3", m])
        step = rng.choice(["x += 1", "x += i", "x = i", f"x = {m}", "x += 2", "x +%= x", f"x += {m}"])
        if rng.random() < 0.4:
            step = f"if i {self.compare()} {rng.choice(['1', m])} {{ {step}; }}"
        facts = [f"i <= {limit}", f"x == {start}", f"x >= {start}", "x <= i", "x == i", f"x <= {limit}", "i == 0"]
        facts = rng.sample(facts, rng.randrange(1, 4))
        clauses = [f"invariant {{ {', '.join(facts)} }}"] if rng.random() < 0.8 else []
        if rng.random() < 0.6:
            clauses.insert(0, f"decreases {{ {limit} - i }}")
        fn.body = [
            f"    let mut x: u64 = {start};", "    let mut i: u64 = 0;",
            " ".join([f"    while i < {limit}", *clauses, "{"]),
            f"        {step}" + ("" if step.endswith("}") else ";"), "        i += 1;", "    }",
            f"    {rng.choice(['x', 'x', 'x + i', 'i'])}",
        ]
        return fn

    def error(self, name):
        """`?` leaves the function with the error of the callee."""
        rng = self.rng
        fn, (n, m) = self.start(name, "R", "UU")
        item = lambda: rng.choice([n, m, n, m, str(rng.choice(SMALL))])
        good, bad = f"Ok(new S {{ a: {item()}, b: {item()} }})", f"Err(new E {{ c: {item()} }})"
        for helper in self.helpers:
            call = f"{helper.name}({item()}, {item()})?"
            if rng.random() < 0.5:
                call = f"(if {n} {self.compare()} {rng.choice([m, '2'])} {{ {call[:-1]} }} else {{ {good} }})?"
            fn.body = [f"    let p = {call};", f"    Ok(new S {{ b: p.b, a: {rng.choice(['p.a', item()])} }})"]
            return fn
        # The prover knows the result of a function that only makes it.
        value = rng.choice([good, bad, bad])
        if rng.random() < 0.3:
            value = f"if {n} {self.compare()} {m} {{ {bad} }} else {{ {good} }}"
        fn.body = [f"    {value}"]
        return fn

    def signed(self, name):
        """All operations near the ends of i64, and with divisors of both signs."""
        rng = self.rng
        fn, _ = self.start(name, "I", "II")
        names = [n for n, _, _ in fn.params]
        for _ in range(rng.randrange(1, 3)):
            right = rng.choice([*names, *names, literal("I", rng.randrange(-3, 4)), "(-1)"])
            value = f"{rng.choice(names)} {rng.choice('+-*//%%')} {right}"
            if rng.random() < 0.2:
                value = f"-{rng.choice(names)}"
            elif rng.random() < 0.2:
                value = f"{names[0]} {rng.choice('//%')} {rng.choice([names[1], '(-1)'])}"
            fn.body.append(f"    let x{len(names)}: i64 = {value};")
            names.append(f"x{len(names)}")
        fn.body.append(f"    {names[-1]}")
        return fn

    def rows(self, name):
        """A loop that writes columns, of which the invariants keep only a part."""
        rng = self.rng
        fn, (n,) = self.start(name, "U", rng.choice(["U", "UK", "UKK"]))
        fn.table = True
        keys = [p for p, ty, _ in fn.params if ty == "K"] + ["0", "1"]
        cell = lambda: f"T[{rng.choice(keys[:2])}].{rng.choice('an')}"
        write = lambda items: f"{cell()} {rng.choice(['=', '=', '+=', '+%='])} {rng.choice(items)};"
        limit = rng.choice([n, "2", "3"])
        facts = [f"i <= {limit}"]
        for _ in range(rng.randrange(0, 4)):
            one = cell()
            facts.append(f"{one} {rng.choice(['==', '==', '<=', '>='])} {rng.choice([f'old({one})', f'old({one})', 'i', n, '0'])}")
            if rng.random() < 0.4 and keys[0] != "0":
                other = f"T[{keys[1]}].{rng.choice('an')}"
                facts[-1] = f"{keys[0]} == {keys[1]} || {other} == old({other})"
        body = [f"        {write(['i', n, '1', '1'])}" for _ in range(rng.randrange(1, 3))]
        if rng.random() < 0.3:
            body = [f"        if i {self.compare()} {rng.choice(['1', n])} {{", *body, "        }"]
        fn.body = [f"    {write([n, '0', '1'])}" for _ in range(rng.randrange(0, 2))]
        fn.body += [
            "    let mut i: u64 = 0;",
            f"    while i < {limit} invariant {{ {', '.join(facts)} }} {{" if rng.random() < 0.85 else f"    while i < {limit} {{",
            *body, "        i += 1;", "    }",
            *[f"    {write([n, 'i'])}" for _ in range(rng.randrange(0, 2))],
            f"    {rng.choice([cell(), 'i'])}",
        ]
        return fn

    def range_only(self, name):
        """A `for`, whose invariants the prover has to find itself."""
        rng = self.rng
        fn, numbers = self.start(name, "U", "UU")
        ends = rng.sample([f"{numbers[0]} % 4", f"{numbers[1]} % 6", "0", "3"], 2)
        if rng.random() < 0.5:
            ends = ["low", "high"]
            fn.body = [f"    let {x}: i64 = {literal('I', rng.randrange(-4, 4))};" for x in ends]
        leave = f"if x {self.compare()} {rng.choice([*numbers, '2'])} {{ {rng.choice(['break', 'continue'])}; }}"
        fn.body += [
            "    let mut x: u64 = 1;", f"    for i in {ends[0]}..{ends[1]} {{",
            *([f"        {leave}"] if rng.random() < 0.4 else []),
            f"        x = (x +% x) +% {rng.choice([*numbers, '1'])};", "    }", "    x",
        ]
        return fn

    def lent(self, name):
        """A callee changes a vector, of which the caller only knows the contract of the callee."""
        rng = self.rng
        if not self.helpers:
            fn, numbers = self.start(name, "U", "VU")
            vector = fn.params[0][0]
            # A name with `b` never gets another vector, for it belongs to the caller.
            fn.params[0] = ("b" + vector, "V", "mut")
            vector = "b" + vector
            for _ in range(rng.randrange(0, 3)):
                fn.body += self.changes(vector, numbers, "    ")
            fn.body.append(f"    {rng.choice([f'{vector}.len()', element(vector, 0), *numbers, '1'])}")
            return fn
        fn, numbers = self.start(name, rng.choice("VU"), "VU")
        vector, callee = fn.params[0][0], self.helpers[0].name
        for _ in range(rng.randrange(0, 2)):
            fn.body += self.changes(vector, numbers, "    ")
        for _ in range(rng.randrange(1, 3)):
            call = f"{callee}(mut {vector}, {rng.choice([*numbers, *numbers, '1'])})"
            way, t = rng.randrange(7), self.fresh("t")
            if way < 2:
                fn.body.append(f"    let {t} = {call};")
                numbers.append(t)
            elif way == 2:
                fn.body.append(f"    let _{t} = {call};")
            elif way == 3:
                fn.body.append("    " + update(vector, self.place(vector), "+", call))
            elif way == 4:
                fn.body.append("    " + store(vector, self.place(vector), call))
            elif way == 5:
                fn.body.append(f"    if {numbers[0]} {self.compare()} {rng.choice(SMALL)} {{ let _{t} = {call}; }}")
            else:
                i = self.fresh("i")
                fn.body += [f"    for {i} in 0..{rng.randrange(1, 3)} {{ let _{t} = {call}; }}"]
            if rng.random() < 0.3:
                fn.body += self.changes(vector, numbers, "    ")
        fn.body.append(f"    {vector}" if fn.ret == "V" else f"    {rng.choice([numbers[-1], f'{vector}.len()', element(vector, 0)])}")
        return fn

    def maps(self, name):
        """The keys, the values and the size of a local map."""
        rng = self.rng
        fn, numbers = self.start(name, "U", "UU")
        m = self.fresh("m")
        new = NEW_MAPS["u64"]
        keys = [*numbers, "0", "1"]

        def change(pad, i=None):
            key = lambda: i if i and rng.random() < 0.6 else rng.choice(keys)
            item = rng.choice([*numbers, "0", "5", f"{m}.get_or({key()},{rng.choice(['0', '3'])}) +% 1", f"{m}.len()", f"{m}[{key()}]", f"{m}.get({key()}).unwrap_or(4)"])
            kind = rng.randrange(14)
            if kind < 6:
                return [f"{pad}{m}[{key()}] = {item};"]
            if kind < 9:
                t = self.fresh("t")
                return [f"{pad}let {t} = {m}.remove({key()});"]
            if kind == 9:
                return [f"{pad}{m}.clear();"]
            if kind == 10:
                return [f"{pad}{m} = {new};"]
            if kind == 11 and not i:
                old = self.fresh("o")
                back = [f"{pad}{m}[{key()}] = 2;", pad + move(m, old)] if rng.random() < 0.6 else []
                return [pad + move(f"let mut {old}", m), f"{pad}{m} = {new};", *back]
            if kind == 12:
                # Without a model, so this only compares the code.
                return [f"{pad}{m}[{key()}] {rng.choice(['=', '+='])} {rng.choice([*numbers, '2'])};"]
            test = rng.choice([f"{m}.has({key()})", f"{rng.choice(keys)} {self.compare()} {rng.choice(keys)}", f"{m}.len() > 1"])
            return [f"{pad}if {test} {{", *change(pad + "    ", i or "0"), f"{pad}}}"]

        fn.body = [f"    let mut {m} = {new};"]
        for _ in range(rng.randrange(1, 5)):
            if rng.random() > 0.25:
                fn.body += change("    ")
                continue
            i, limit = self.fresh("i"), rng.choice(["2", "3", f"{numbers[0]} % 4"])
            body = [line for _ in range(rng.randrange(1, 3)) for line in change("        ", i)]
            if rng.random() < 0.4:
                fn.body += [f"    for {i} in 0..{limit} {{", *body, "    }"]
                continue
            k = rng.choice(keys)
            facts = [f"{i} <= {limit}", f"{m}.len() {rng.choice(['==', '<=', '>='])} {rng.choice([i, '0', '1'])}"]
            facts += rng.sample([f"{m}.has({k})", f"!{m}.has({k})", f"{m}.get_or({k},0) == {rng.choice([*numbers, '5', '0'])}", f"{m}.get({k}).is_none()"], rng.randrange(0, 2))
            fn.body += [f"    let mut {i}: u64 = 0;", f"    while {i} < {limit} invariant {{ {', '.join(facts)} }} {{", *body, f"        {i} += 1;", "    }"]
        k = rng.choice(keys)
        fn.body.append("    " + rng.choice([f"{m}.len()", f"{m}.get_or({k},{rng.choice(['0', '9', numbers[1]])})", f"if {m}.has({k}) {{ {m}[{k}] }} else {{ 0 }}", f"{m}[{k}]"]))
        return fn

    def taken_vector(self, name):
        """The callee returns a number from a vector that only its contract still mentions."""
        rng = self.rng
        fn, numbers = self.start(name, "U", "VU")
        vector = fn.params[0][0]
        for _ in range(rng.randrange(0, 3)):
            fn.body += self.changes(vector, numbers, "    ")
        for helper in self.helpers:
            args = [f"take {vector}" if ty == "V" else rng.choice(numbers) for _, ty, _ in helper.params]
            fn.body.append(f"    {helper.name}({', '.join(args)})")
            return fn
        fn.body.append(f"    {vector}{rng.choice(['.len()', '[0]', '[1]', '.get(1).unwrap_or(2)'])}")
        return fn


def observations(ty):
    """(definedness, u64 or i64 term) of each part of a result, as contract expressions of `r`."""
    if ty in "UI":
        return ["{r}"]
    return {
        "B": ["(if {r} { 1 } else { 0 })"],
        "S": ["{r}.a", "{r}.b"],
        "N": ["{r}.s.a", "{r}.s.b", "{r}.c"],
        "O": [
            "(match {r} { Some(p) => 1, None => 0 })",
            "(match {r} { Some(p) => p.a, None => 0 })",
            "(match {r} { Some(p) => p.b, None => 0 })",
        ],
        "R": [
            "(match {r} { Ok(p) => 1, Err(p) => 0 })",
            "(match {r} { Ok(p) => p.a, Err(p) => p.c })",
            "(match {r} { Ok(p) => p.b, Err(p) => 0 })",
        ],
        "G": ["{r}.a", "{r}.b"],
        "X": [
            "(match {r} { D.End as p => 1, D.Off as p => 0 })",
            "(match {r} { D.End as p => p.a, D.Off as p => p.a })",
            "(match {r} { D.End as p => p.b, D.Off as p => 0 })",
        ],
        "V": [
            "{r}.len()",
            *(f"(if {{r}}.len() > {i} {{ {element('{r}', i)} }} else {{ 0 }})" for i in range(5)),
        ],
    }[ty]


CELLS = [f"T[{k}].{c}" for k in range(ROWS) for c in "an"] + [
    f"W[{k}].a" for k in range(ROWS)
]


def literal(ty, value):
    if ty == "U":
        return str(value)
    if ty == "I":
        return str(value) if value >= 0 else f"(-{-value})"
    if ty == "B":
        return "true" if value else "false"
    if ty == "K":
        return f"q{value}"
    if ty == "D":
        return f"new D.On {{ a: {value[0]}, b: {value[1]} }}"
    if ty == "S":
        return f"new S {{ a: {value[0]}, b: {value[1]} }}"
    if ty == "N":
        return f"new N {{ s: {literal('S', value[0])}, c: {value[1]} }}"
    if ty == "O":
        return "None" if value is None else f"Some({literal('S', value)})"
    return f"[{', '.join(map(str, value))}]"


def random_value(rng, ty):
    def number():
        return rng.choice(EDGES if rng.random() < 0.07 else SMALL)

    if ty == "U":
        return number()
    if ty == "I":
        return rng.choice([-(2**63), 2**63 - 1]) if rng.random() < 0.07 else rng.randrange(-5, 6)
    if ty == "B":
        return rng.random() < 0.5
    if ty == "K":
        return rng.randrange(ROWS)
    if ty in "SD":
        return (number(), number())
    if ty == "N":
        return ((number(), number()), number())
    if ty == "O":
        return None if rng.random() < 0.3 else (number(), number())
    return [number() for _ in range(rng.choice([0, 1, 2, 2, 3, 3]))]


def near(rng, term, value, exact):
    """Conditions on a u64 term that `value` meets."""
    if exact or rng.random() < 0.3:
        return [f"{term} == {value}"]
    facts = []
    if value > 0 and rng.random() < 0.6:
        facts.append(f"{term} >= {value - min(value, rng.randrange(0, 3))}")
    if value < U64 - 9:
        facts.append(f"{term} <= {value + rng.randrange(0, 9)}")
    return facts


def restrict(rng, name, ty, value, exact):
    if ty == "U":
        return near(rng, name, value, exact)
    if ty == "I":
        if exact:
            return [f"{name} == {literal('I', value)}"]
        low, high = max(value - 3, -(2**63)), min(value + 3, 2**63 - 1)
        return [f"{name} >= {literal('I', low)}", f"{name} <= {literal('I', high)}"]
    if ty == "B":
        return [name if value else f"!{name}"]
    if ty == "K":
        return [f"{name} < T.len()"]
    if ty in "SD":
        return near(rng, f"{name}.a", value[0], exact) + near(rng, f"{name}.b", value[1], exact)
    if ty == "N":
        return restrict(rng, f"{name}.s", "S", value[0], exact) + near(
            rng, f"{name}.c", value[1], exact
        )
    if ty == "O":
        if value is None:
            return [f"match {name} {{ Some(p) => false, None => true }}"]
        facts = near(rng, "p.a", value[0], exact) + near(rng, "p.b", value[1], exact)
        return [f"match {name} {{ Some(p) => {' && '.join(facts or ['true'])}, None => false }}"]
    facts = [f"{name}.len() == {len(value)}"]
    for i, item in enumerate(value):
        facts += near(rng, element(name, i), item, exact)
    return facts


class Case:
    def __init__(self, options, number):
        self.options = options
        self.number = number
        self.rng = random.Random(f"{options.seed}-{number}")
        self.stats = collections.Counter()
        self.findings = []

    def report(self, kind, program, detail):
        self.stats[kind] += 1
        path = Path(self.options.keep) / f"{self.options.seed}-{self.number}-{len(self.findings)}-{kind}.ax"
        path.write_text(program + "".join(f"// {line}\n" for line in detail.splitlines()))
        self.findings.append(f"{kind}: case {self.number}, {path}")

    def invoke(self, args, timeout):
        """The exit code, or None after the time limit, and the output."""
        process = subprocess.Popen(
            args,
            cwd=ROOT,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            errors="replace",
            start_new_session=True,
        )
        try:
            out, _ = process.communicate(timeout=timeout)
            return process.returncode, out
        except subprocess.TimeoutExpired:
            # Z3 is a child of the compiler.
            os.killpg(process.pid, signal.SIGKILL)
            process.communicate()
            return None, ""

    def proves(self, program):
        """True for a proof of all functions. Anything else than a refusal is a finding."""
        path = self.folder / "proof.ax"
        path.write_text(program)
        code, out = self.invoke(
            [self.options.stage1, "--verify-only", str(path)], self.options.timeout
        )
        if code == 0 and "VERIFY OK" in out:
            self.stats["proofs"] += 1
            return True
        reason = re.sub(r"`[a-z]+[0-9]+`", "`x`", out.strip().split("\n")[0])
        reason = re.sub(r"^\[axiomc-self\] error: case:\d+:\d+: ", "", reason)
        if code is None:
            self.stats["refused: time limit"] += 1
        elif code in (2, 3, 5, 6) and "[axiomc-self] error:" in out:
            self.stats[f"refused: {reason}"] += 1
        else:
            self.report("crash", program, out)
        return False

    @staticmethod
    def checkers(fn):
        """The contract as two functions, which read the vectors as they were before the call."""
        # A state can move only once, so its fields come as a struct.
        types = {**TYPES, "D": "S", "G": "S", "X": "Result<S, F>"}
        params = ", ".join(f"{name}: {types[ty]}" for name, ty, _ in fn.params)
        promise = re.sub(r"\bold\(", "(", " && ".join(f"({e})" for e in fn.ensures) or "true")
        before = " && ".join(f"({c})" for c in fn.requires) or "true"
        numbers = [name for name, ty, _ in fn.params if ty == "U"]
        helpers = []

        def count(found):
            name = f"count{len(helpers)}"
            params = "".join(f", {n}: u64" for n in numbers)
            helpers.append(
                f"fn {name}(v: Vec<u64>{params}) -> u64 {{ let mut i: u64 = 0; let mut n: u64 = 0; "
                f"while i < v.len() {{ let e = v[i]; if {found.group(2)} {{ n += 1; }} i += 1; }} n }}"
            )
            return f"{name}({', '.join([found.group(1), *numbers])})"

        promise = COUNT.sub(count, promise)
        return helpers + [
            f"fn meets({params}) -> bool {{ {before} }}",
            f"fn holds(r: {types[fn.ret]}, {params}) -> bool {{ "
            + promise.replace("D.End as p", "Ok(p)").replace("D.Off as p", "Err(p)")
            + " }",
        ]

    def main_program(self, functions, calls, proved=False):
        lines = ["module case", PRELUDE]
        lines += [f.text(checked=f is not functions[-1] or proved) for f in functions]
        if proved:
            lines += self.checkers(functions[-1])
        lines += ["fn main() -> u64 uses { Console, Io, T, W } {"]
        lines += [f"    let from = {START};"]
        for i in range(ROWS):
            lines += [f"    let q{i} = T.insert(0, 0);", f"    let _w{i} = W.insert(0);"]
        for at, (fn, args, cells) in enumerate(calls):
            lines.append(f"    if from <= {at} {{")
            lines += [f"        {c} = {v};" for c, v in zip(CELLS, cells)]
            names = []
            for (name, ty, taken), value in zip(fn.params, args):
                text = literal(ty, value)
                if ty == "V" and (not taken or taken == "mut"):
                    # A variable, as a borrowed literal has no name for the contract.
                    for copy in "bc" if taken and proved else "b":
                        lines.append(f"        let mut {copy}: Vec<u64> = {NEW_VECTOR};")
                        lines += ["        " + append(copy, item) for item in value]
                    names.append("mut b" if taken else "b")
                    continue
                if ty == "D":
                    lines.append(f"        let s = {text};")
                    names.append("take s")
                    continue
                if proved and ty == "V":
                    lines.append(f"        let mut c: Vec<u64> = {NEW_VECTOR};")
                    lines += ["        " + append("c", item) for item in value]
                if ty == "V" and not value:
                    lines.append(f"        let e: Vec<u64> = {NEW_VECTOR};")
                    text = "take e"
                elif ty == "V":
                    text = f"take {text}"
                names.append(text)
            pad = "        "
            if proved:
                given = ", ".join(
                    literal("S", value) if ty == "D" else "c" if name.startswith(("take ", "mut ")) else name
                    for name, value, (_, ty, _) in zip(names, args, fn.params)
                )
                lines.append(f"{pad}if meets({given}) {{")
            lines.append(f"{pad}let r = {fn.name}({', '.join(names)});")
            seen = [o.replace("{r}", "r") for o in observations(fn.ret)] + CELLS
            lines.append(f"        Console.print({at}, {', '.join(seen)});")
            if proved:
                result = {
                    "G": "new S { a: r.a, b: r.b }",
                    "X": "x",
                }.get(fn.ret, "r")
                if fn.ret == "X":
                    lines.append(
                        f"{pad}let x: Result<S, F> = match r {{ D.End as p => Ok(new S {{ a: p.a, b: p.b }}), "
                        "D.Off as p => Err(new F { a: p.a }) };"
                    )
                lines.append(f"{pad}if !holds({result}, {given}) {{ Console.print(\"BROKEN\", {at}); }}")
                lines.append(f"{pad}}} else {{ Console.print({at}, 0); }}")
            lines.append("    }")
        return "\n".join(lines + ["    0", "}"]) + "\n"

    def run(self, program, count):
        """The printed values of each call, or None for a call that stops the program."""
        source, ir, binary = (self.folder / n for n in ("run.ax", "run.ll", "run"))
        source.write_text(program)
        code, out = self.invoke([self.options.stage1, "--llvm", str(source), str(ir)], 20)
        if code != 0:
            reason = out.strip().split("\n")[0]
            reason = re.sub(r"`[a-z]+[0-9]+`", "`x`", reason)
            self.stats["no program: " + re.sub(r"case:\d+:\d+: ", "", reason)] += 1
            if code not in (2, 3, 5, 6):
                self.report("crash", program, out)
            return None
        code, out = self.invoke(
            ["clang", "-O1", "-w", "-Wno-override-module", *self.options.objects, str(ir), "-o", str(binary)]
            + (["-Wl,-dead_strip"] if sys.platform == "darwin" else ["-Wl,--gc-sections", "-pthread", "-lm"]),
            60,
        )
        if code != 0:
            self.report("bad-ir", program, out)
            return None
        results = []
        while len(results) < count:
            start = len(results)
            code, native = self.invoke([str(binary), str(start)], 10)
            if code is None:
                self.stats["a loop takes too long"] += 1
                return None
            source.write_text(program.replace(START, str(start)))
            code, rust = self.invoke([self.options.axiom, "run", str(source)], 20)
            if code is None or "Tier 0 S" in rust or rust.startswith("error"):
                self.stats["Rust refuses: " + re.sub(r"'.*\d: ", "", " ".join(rust.split("\n")[:5]))[:200]] += 1
                return None
            mine, reference = self.values(native), self.values(rust)
            if "step fuel exhausted" in rust:
                self.stats["a loop takes too long"] += 1
                reference = mine = {k: v for k, v in mine.items() if k in reference}
                if reference != self.values(rust):
                    self.report("miscompile", program, f"from {start}\nself:\n{native}\nRust:\n{rust}")
                return None
            if mine != reference:
                self.report("miscompile", program, f"from {start}\nself:\n{native}\nRust:\n{rust}")
                return None
            for at in range(start, count):
                if at not in mine:
                    results.append(None)
                    break
                results.append(mine[at])
        return results

    @staticmethod
    def values(output):
        found = {}
        for line in output.split("\n"):
            if re.fullmatch(r"\d+( -?\d+)+", line):
                number, *values = map(int, line.split())
                found[number] = values
            elif line.startswith("BROKEN"):
                found[line] = True
        return found

    def execute(self):
        rng = self.rng
        small = rng.random() < 0.4
        make = (Small if small else Generator)(rng)
        make.in_loop_condition = False
        create = lambda name: make.function(name, name != "f")
        count = rng.choice([0, 0, 1, 1, 2])
        if small:
            create = rng.choice(
                [make.vectors] * 3 + [make.rows, make.rows] + [make.lent, make.lent, make.maps, make.maps] + [make.loop_only, make.taken_vector, make.error, make.signed, make.range_only]
            )
            count = int(create in (make.taken_vector, make.error, make.lent) or (create == make.vectors and rng.random() < 0.3))
        functions = []
        for i in range(count):
            helper = create(f"g{i}")
            self.contract(helper, functions)
            functions.append(helper)
            make.helpers.append(helper)
        fn = create("f")
        if not fn.table and rng.random() < 0.5:
            self.contract(fn, functions)
        fn.requires, fn.ensures = [], []
        functions.append(fn)
        calls = []
        for target in functions:
            for _ in range(5 if target is fn else 3):
                calls.append(self.input(target))
        program = self.main_program(functions, calls)
        results = self.run(program, len(calls))
        if results is None:
            return self
        self.stats["programs"] += 1
        for _ in range(4):
            self.attack_call(make)
        before = "".join(f.text(f.requires, f.ensures) for f in functions[:-1])
        for call, result in zip(calls, results):
            if call[0] is fn:
                self.attack(before, fn, call, result)
        return self

    def input(self, fn):
        args = [random_value(self.rng, ty) for _, ty, _ in fn.params]
        if fn.small:
            args = [(a + [1, 2, 3])[:max(2, len(a))] if isinstance(a, list) else a for a in args]
            if fn.ret == "I" and self.rng.random() < 0.5:
                args[0] = self.rng.choice([-(2**63), -(2**63), -(2**63) + 1, 2**63 - 2, 2**63 - 1])
                args[1] = self.rng.choice([args[1], -1, 0])
        for (name, ty, _), i in zip(fn.params, range(len(args))):
            limit = fn.bounds.get(name) if ty == "U" else None
            if limit is not None and args[i] > limit:
                args[i] = self.rng.randrange(limit + 1)
        return fn, args, [random_value(self.rng, "U") for _ in CELLS]

    def contract(self, fn, before):
        """Gives a function a random contract that has a proof, if one is found."""
        rng = self.rng
        fn.bounds = {
            name: rng.choice([3, 9, 100])
            for name, ty, _ in fn.params
            if ty == "U" and rng.random() < 0.7
        }
        fn.requires = [f"{name} <= {limit}" for name, limit in fn.bounds.items()]
        for name, ty, _ in fn.params:
            if ty == "V" and (fn.small or rng.random() < 0.6):
                fn.requires.append(f"{name}.len() > {2 if fn.small else rng.choice([0, 1, 2])}")
            if ty == "V" and rng.random() < 0.2:
                fn.requires.append(
                    rng.choice(
                        [
                            f"(1..{name}.len()).all(|k| {name}[k - 1] <= {name}[k])",
                            f"(0..{name}.len()).all(|k| {name}[k] < 9)",
                        ]
                    )
                )
        text = "".join(f.text(f.requires, f.ensures) for f in before)
        for _ in range(10 if fn.small else 5):
            fn.ensures = [self.promise(fn) for _ in range(rng.choice([1, 1, 2]))]
            program = (
                f"module case\n{PRELUDE}{text}{fn.text(fn.requires, fn.ensures)}"
                "fn main() -> u64 { 0 }\n"
            )
            if self.proves(program):
                self.check_contract(fn, before, program)
                return
        fn.ensures = []

    def promise(self, fn):
        rng = self.rng
        terms = [o.replace("{r}", "r") for o in observations(fn.ret)]
        inputs = [name for name, ty, _ in fn.params if ty == ("I" if fn.ret == "I" else "U")]
        vectors = [(name, taken) for name, ty, taken in fn.params if ty == "V"]
        compare = ["==", "!=", "<", "<=", ">", ">="]
        if vectors and vectors[0][1] and fn.ret == "U" and rng.random() < 0.5:
            name = vectors[0][0]
            now = rng.choice([f"{name}.len()", element(name, 0), element(name, 1)])
            other = rng.choice(["r", "r", *inputs, f"old({now})"])
            return f"{now} {rng.choice(['==', '==', *compare])} {other}"
        if vectors and rng.random() < (0.7 if fn.small else 0.3):
            name, taken = rng.choice(vectors)
            count = f"{name}.filter(|e| {predicate(rng, fn)}).count()"
            count = f"old({count})" if taken else count
            left = rng.choice(terms)
            if fn.ret == "V" and rng.random() < 0.8:
                same = COUNT.search(count).group(2) if rng.random() < 0.7 else predicate(rng, fn)
                left = f"r.filter(|e| {same}).count()"
            right = rng.choice([count, count, str(rng.choice(SMALL)), f"{count} + 1"])
            return f"{left} {rng.choice(['==', '==', *compare])} {right}"
        if vectors and rng.random() < 0.5:
            name, taken = rng.choice(vectors)
            # Without `old`, a taken vector has the value that it has at the end.
            before = taken and rng.random() < 0.7
            item = f"old({name}[k])" if before else f"{name}[k]"
            count = f"old({name}.len())" if before else f"{name}.len()"
            inputs += [count, count]
            left = item
            if fn.ret == "V":
                left, count = "r[k]", "r.len()"
                right = rng.choice([item, item, "k", str(rng.choice(SMALL))])
                if rng.random() < 0.3:
                    return f"r.len() {rng.choice(['==', '>=', '<'])} {inputs[-1]}"
            else:
                right = rng.choice([*(terms if fn.ret == "U" else []), str(rng.choice(SMALL)), "k"])
            query = rng.choice(["all", "all", "any"])
            text = (
                f"({rng.choice([0, 0, 1])}..{count}).{query}"
                f"(|k| {left} {rng.choice(compare)} {right})"
            )
            if fn.ret == "B":
                return f"r == {text}"
            if rng.random() < 0.3:
                text += f" || {rng.choice(terms)} {rng.choice(compare)} {rng.choice(SMALL)}"
            return text
        other = rng.choice(inputs + [str(rng.choice(SMALL))])
        if rng.random() < 0.3 and fn.ret != "I":
            other = f"{other} + {rng.choice(SMALL)}"
        text = f"{rng.choice(terms)} {rng.choice(compare)} {other}"
        if rng.random() < 0.3:
            text += f" || {rng.choice(terms)} {rng.choice(compare)} {rng.choice(SMALL)}"
        return text

    def check_contract(self, fn, before, program):
        taken = [name for name, _, taken in fn.params if taken]
        bare = re.sub(r"\bold\((\w+\.filter\(.*?\)\.count\(\)|[^()]*(\([^()]*\))?)\)", "", " ".join(fn.ensures))
        if any(re.search(rf"\b{name}\b", bare) for name in taken):
            # No caller sees what is left of a taken vector, but the proof of `f` can use it.
            return
        calls = [self.input(fn) for _ in range(12)]
        results = self.run(self.main_program([*before, fn], calls, True), len(calls))
        if results is None:
            return
        self.stats["contracts checked by runs"] += 1
        _, out = self.invoke([str(self.folder / "run"), "0"], 10)
        if None in results or "BROKEN" in out:
            self.report(
                "false-proof", program, f"inputs {[c[1] for c in calls]}\nresults {results}\n{out}"
            )

    def attack_call(self, make):
        """A caller without `ensures` still has to meet the `requires` of its callee."""
        rng = self.rng
        caller, callee = Function("c"), Function("p")
        make.helpers, make.table, make.exotic, make.state = [], False, False, None
        make.taken, make.borrowed, make.visits = None, set(), []
        for fn in (caller, callee):
            for _ in range(rng.randrange(1, 4)):
                ty = rng.choice("UUUUVS")
                name = make.fresh("v" if ty == "V" else "a")
                fn.params.append((name, ty, False))
        scope = [(name, ty, False) for name, ty, _ in callee.params]
        callee.requires = [make.value_B(scope, 1) for _ in range(rng.choice([1, 1, 2]))]
        scope = [(name, ty, False) for name, ty, _ in caller.params]
        caller.bounds = {n: rng.choice([1, 3, 9]) for n, ty, _ in caller.params if ty == "U"}
        caller.requires = [f"{name} <= {limit}" for name, limit in caller.bounds.items()]
        if rng.random() < 0.5:
            caller.requires.append(make.value_B(scope, 1))
        for _ in range(rng.randrange(3)):
            name = make.fresh()
            value = str(rng.choice(SMALL)) if rng.random() < 0.6 else make.value_U(scope, 1)
            caller.body.append(f"    let {name} = {value};")
            scope.append((name, "U", False))
        if rng.random() < 0.3:
            name = make.fresh("v")
            caller.body.append(f"    let {name} = {literal('V', [rng.choice(SMALL) for _ in range(3)])};")
            scope += [(name, "V", False)] * 2
        args = [make.value(ty, scope, 1) if ty != "V" else make.pick(scope, "V") for _, ty, _ in callee.params]
        if None in args:
            return
        call = f"p({', '.join(args)})"
        if rng.random() < 0.3:
            caller.body += [f"    if {make.value_B(scope, 1)} {{ return 8888; }}", f"    {call}"]
        elif rng.random() < 0.3:
            caller.body.append(f"    if {make.value_B(scope, 1)} {{ {call} }} else {{ 8888 }}")
        else:
            caller.body.append(f"    {call}")
        callee.body = ["    0"]
        texts = [callee.text(callee.requires), caller.text(caller.requires)]
        program = "\n".join(["module case", PRELUDE, *texts, "fn main() -> u64 { 0 }"]) + "\n"
        self.stats["calls with a requires"] += 1
        if not self.proves(program):
            return
        # The callee returns this number for what it must never see.
        callee.body = [f"    if {' && '.join(f'({c})' for c in callee.requires)} {{ 0 }} else {{ 7777 }}"]
        callee.requires = []
        calls = [self.input(caller) for _ in range(12)]
        results = self.run(self.main_program([callee, caller], calls, True), len(calls))
        if results is None:
            return
        self.stats["calls checked by runs"] += 1
        # Another operation of the caller can stop it, but the callee must not see a wrong argument.
        if any(result and result[0] == 7777 for result in results):
            self.report("false-proof", program, f"inputs {[c[1] for c in calls]}\nresults {results}")

    def attack(self, before, fn, call, result):
        rng = self.rng
        _, args, cells = call
        for exact in (True, False):
            requires = []
            for (name, ty, _), value in zip(fn.params, args):
                requires += restrict(rng, name, ty, value, exact)
            keys = [(n, v) for (n, ty, _), v in zip(fn.params, args) if ty == "K"]
            if fn.table:
                requires += [f"T.len() == {ROWS}", f"W.len() == {ROWS}"]
                for key, row in keys:
                    for at, column in enumerate("an"):
                        requires += near(rng, f"T[{key}].{column}", cells[2 * row + at], exact)
                if len(keys) == 2:
                    same = keys[0][1] == keys[1][1]
                    requires.append(f"{keys[0][0]} {'==' if same else '!='} {keys[1][0]}")
                for cell, value in zip(CELLS, cells):
                    requires += near(rng, cell, value, exact)
            guard = ""
            if not exact:
                guard = self.unlike(fn, args, cells)
            if result is None:
                wrong = [f"{guard}r == r" if fn.ret in "UIB" else f"{guard}true"]
                self.claim(before, fn, requires, wrong, f"stops for {args} {cells}", False)
                continue
            terms = [o.replace("{r}", "r") for o in observations(fn.ret)]
            seen = list(zip(terms, result))
            if fn.table:
                after = result[len(terms):]
                seen += list(zip(CELLS, after))
                for key, row in keys:
                    seen += [(f"T[{key}].{c}", after[2 * row + at]) for at, c in enumerate("an")] * 2
            names = {name: value for (name, ty, _), value in zip(fn.params, args) if ty == "U"}
            if fn.ret == "V" and result[0] < 6 and rng.random() < (0.7 if fn.small else 0.2):
                wrong, right, reason = self.relation(fn, args, result, names)
                self.claim(before, fn, requires, [f"{guard}{wrong}"], f"{reason} for {args}", False)
                if exact:
                    self.stats["true counts"] += 1
                    self.stats["true counts with a proof"] += self.claim(
                        before, fn, requires, [right], "true", True
                    )
                continue
            counts = []
            for _ in range(2):
                for (name, ty, taken), value in zip(fn.params, args):
                    if ty == "V":
                        test = predicate(rng, fn)
                        count = f"{name}.filter(|e| {test}).count()"
                        counts.append((f"old({count})" if taken else count, counted(test, value, names)))
                if fn.ret == "V" and result[0] < 6:
                    test = predicate(rng, fn)
                    if counts and rng.random() < 0.5:
                        test = COUNT.search(counts[-1][0]).group(2)
                    counts.append(
                        (f"r.filter(|e| {test}).count()", counted(test, result[1 : 1 + result[0]], names))
                    )
            if counts and rng.random() < 0.3:
                term, value = rng.choice(counts)
            else:
                term, value = rng.choice(seen)
            if rng.random() < 0.05:
                absurd = rng.choice(["1 == 2", f"{term} + 1 == {term}", f"{term} < {term}"])
                if fn.ret != "I" or "==" in absurd[:5]:
                    self.claim(before, fn, requires, [f"{guard}{absurd}"], "never true", False)
            shown = literal("I", value)
            extra = ""
            olds = self.entry_values(fn, args, cells)
            if olds and rng.random() < 0.5:
                old, first = rng.choice(olds)
                extra = f" || {old} != {first}"
            self.claim(
                before, fn, requires, [f"{guard}{term} != {shown}{extra}"],
                f"{term} is {shown} for {args} {cells}", False,
            )
            if exact:
                self.claim(before, fn, requires, [f"{term} == {shown}"], "true", True)

    def relation(self, fn, args, result, names):
        """A wrong and the right difference of a count before and after the function."""
        rng = self.rng
        test = predicate(rng, fn)
        other = test
        if rng.random() < 0.4:
            # Another operand or comparison, or the operands in the other order.
            parts = re.split(r" (==|!=|<=|>=|<|>|&&|\|\|) ", test)
            at = rng.choice([0, 1, 2, 3, 3])
            if at == 1:
                parts[1] = rng.choice(["==", "!=", "<", "<=", ">", ">="])
            elif at == 3:
                parts[0], parts[2] = parts[2], parts[0]
            elif parts[at] != "e":
                parts[at] = rng.choice([*names, str(rng.choice(SMALL))])
            other = " ".join(parts)
        now = counted(test, result[1 : 1 + result[0]], names)
        left = f"r.filter(|e| {test}).count()"
        if rng.random() < 0.3:
            # The prover knows that a count is in 0..=len, and not that it is less.
            size = result[0]
            right = f"{left} <= r.len()"
            wrong = [f"{left} != {now}", f"{left} > r.len()"]
            if now == size:
                wrong.append(f"{left} < r.len()")
            if now > 0:
                wrong += [f"{left} + 1 <= {now}", f"{left} == 0"]
            return rng.choice(wrong), right, f"{test} holds for {now} of {size}"
        right, first = "0", 0
        for (name, ty, taken), value in zip(fn.params, args):
            if ty == "V" and taken:
                right, first = f"old({name}.filter(|e| {other}).count())", counted(other, value, names)
        if first > now:
            left, right, now, first = right, left, first, now
        difference = now - first
        wrong = difference + 1
        if rng.random() < 0.6:
            wrong = rng.choice([n for n in range(4) if n != difference])
        reason = f"the difference of the counts is {difference}"
        # The prover has no bound for a count, so the sum alone could be too large.
        large = f"{right} > 99 || " if right != "0" else ""
        return f"{large}{left} == {right} + {wrong}", f"{large}{left} == {right} + {difference}", reason

    @staticmethod
    def entry_values(fn, args, cells):
        found = [(f"old({c})", v) for c, v in zip(CELLS, cells)] if fn.table else []
        for (name, ty, taken), value in zip(fn.params, args):
            if ty == "K":
                found += [(f"old(T[{name}].{c})", cells[2 * value + at]) for at, c in enumerate("an")]
            if taken:
                found.append((f"old({name}.len())", len(value)))
                found += [(f"old({element(name, i)})", item) for i, item in enumerate(value)]
        return found

    def unlike(self, fn, args, cells):
        """True for each other input, as the start of a disjunction."""
        rng = random.Random(0)
        facts = []
        for (name, ty, taken), value in zip(fn.params, args):
            if not taken and ty != "K":
                facts += restrict(rng, name, ty, value, True)
        for old, value in self.entry_values(fn, args, cells):
            if is_element(old):
                continue
            facts.append(f"{old} == {value}")
        gets = [f"{o} == {v}" for o, v in self.entry_values(fn, args, cells) if is_element(o)]
        return f"!({' && '.join(f'({f})' for f in facts + gets)}) || " if facts + gets else ""

    def claim(self, before, fn, requires, ensures, reason, holds):
        program = f"module case\n{PRELUDE}{before}{fn.text(requires, ensures)}fn main() -> u64 {{ 0 }}\n"
        self.stats["true claims" if holds else "false claims"] += 1
        proved = self.proves(program)
        if proved and not holds:
            self.report("false-proof", program, reason)
        if proved and holds:
            self.stats["true claims with a proof"] += 1
        return proved


def work(job):
    options, number = job
    case = Case(options, number)
    with tempfile.TemporaryDirectory(prefix="axiom-fuzz-") as folder:
        case.folder = Path(folder)
        case.execute()
    return number, case.stats, case.findings


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("axiom", type=Path)
    parser.add_argument("stage1", type=Path)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--seconds", type=int, default=90)
    parser.add_argument("--count", type=int, help="run this many cases instead")
    parser.add_argument("--only", type=int, help="run just this case")
    parser.add_argument("--first", action="store_true", help="stop at the first finding")
    parser.add_argument("--timeout", type=float, default=3, help="limit for one proof")
    parser.add_argument("--jobs", type=int, default=max(1, (os.cpu_count() or 2) - 2))
    parser.add_argument("--keep", default=str(ROOT / "target" / "proof-fuzz"))
    parser.add_argument("--verbose", action="store_true", help="count each kind of refusal")
    options = parser.parse_args()
    options.axiom, options.stage1 = (str(p.resolve()) for p in (options.axiom, options.stage1))
    Path(options.keep).mkdir(parents=True, exist_ok=True)

    stats, findings = collections.Counter(), []
    with tempfile.TemporaryDirectory(prefix="axiom-fuzz-") as folder:
        options.objects = []
        for unit in ("axiom_core", "ax_bytes_hw"):
            target = f"{folder}/{unit}.o"
            subprocess.run(
                ["clang", "-O1", "-ffunction-sections", "-fdata-sections", "-c", f"runtime/{unit}.c", "-o", target],
                cwd=ROOT, check=True,
            )
            options.objects.append(target)
        end = time.monotonic() + options.seconds
        last = options.count if options.count is not None else sys.maxsize
        number = 0
        if options.only is not None:
            number, last, options.jobs = options.only, options.only + 1, 1
        with concurrent.futures.ProcessPoolExecutor(options.jobs) as pool:
            waiting = set()
            while True:
                if options.first and findings:
                    last = number
                while number < last and len(waiting) < 2 * options.jobs and (
                    options.count is not None or options.only is not None or time.monotonic() < end
                ):
                    waiting.add(pool.submit(work, (options, number)))
                    number += 1
                if not waiting:
                    break
                done, waiting = concurrent.futures.wait(
                    waiting, return_when=concurrent.futures.FIRST_COMPLETED
                )
                for future in done:
                    _, counts, found = future.result()
                    stats.update(counts)
                    findings += found
                    for line in found:
                        print(line, flush=True)
    for name, count in stats.most_common():
        if options.verbose or not name.startswith(("refused", "no program", "Rust refuses")):
            print(f"{count:8} {name}")
    print(f"{number} cases, {len(findings)} findings, seed {options.seed}")
    return 1 if findings else 0


if __name__ == "__main__":
    sys.exit(main())
