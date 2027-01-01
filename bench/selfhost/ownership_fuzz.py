#!/usr/bin/env python3
"""Attack the ownership model of the bootstrap compiler with random programs.

`bootstrap/tests/ownership.py` tries one variable in each place with two uses. Here a function
has several owned variables with many uses, which cross in nested `if`, `match`, loops, arenas and
arguments, with `break`, `continue`, `return` and `?`. For each function

* Rust and the bootstrap compiler say if they accept it. What Rust refuses must not pass,
* a function that both accept runs with several arguments and must print what Rust prints,
* AddressSanitizer watches the run, and each container is released exactly once.

A case depends only on --seed and its number, so `--only N` repeats it. Programs with a finding
stay in the folder --keep. Exit code 1 means that there is at least one finding.

    python3 bench/selfhost/ownership_fuzz.py target/debug/axiom target/bootstrap/axiomc
"""

import argparse
import collections
import concurrent.futures
import os
import random
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from fuzz_syntax import NEW_MAPS, NEW_VECTOR, START, TEXT_USES

ROOT = Path(__file__).resolve().parents[2]
COMMON = """\
enum Er { Large }
fn risk(n: u64) -> Result<u64, Er> { if n > 2 { return Err(Er.Large); } Ok(n) }
fn some(n: u64) -> Option<u64> { if n > 2 { return None; } Some(n) }
fn one(n: u64) -> u64 { n +% 1 }
fn bit(b: bool) -> u64 { if b { 1 } else { 0 } }
fn eat(take v: Vec<u64>) -> u64 { v.len() }
fn grow(mut v: Vec<u64>) -> u64 { v.push(1); v.len() }
fn rd(v: Vec<u64>) -> u64 { v.len() }
fn rd1(v: Vec<u64>, n: u64) -> u64 { v.len() *% 10 +% n }
fn rd2(n: u64, v: Vec<u64>) -> u64 { v.len() *% 10 +% n }
fn gr1(mut v: Vec<u64>, n: u64) -> u64 { v.push(n); v.len() *% 10 +% n }
fn ea1(take v: Vec<u64>, n: u64) -> u64 { v.push(n); v.len() *% 10 +% n }
fn ea2(n: u64, take v: Vec<u64>) -> u64 { v.push(n); v.len() *% 10 +% n }
fn two(mut v: Vec<u64>, n: u64, w: Vec<u64>) -> u64 { v.push(n); v.len() *% 10 +% w.len() }
fn both(take v: Vec<u64>, n: u64, take w: Vec<u64>) -> u64 { v.push(n); v.len() *% 10 +% w.len() }
fn same(take v: Vec<u64>) -> Vec<u64> { v }
fn pick(c: bool, take v: Vec<u64>, take w: Vec<u64>) -> Vec<u64> { if c { return w; } v.push(8); v }
struct C { v: Vec<u64>, b: Vec<u8>, t: Map<u64, u64>, w: Map<str, u64>, s: StrBuf, n: u64 }
fn mk(n: u64) -> C {
    new C { v: [], b: Vec<u8>.with_capacity(2), t: Map<u64, u64>.new(), w: Map<str, u64>.new(), s: StrBuf.new(), n }
}
impl C {
    fn size(self) -> u64 { self.v.len() +% self.b.len() +% self.t.len() +% self.w.len() +% self.s.len() +% self.n }
    fn bump(mut self, k: u64) -> u64 { self.v.push(k); self.b.push(k % 250); self.t[k] = 1; self.w["a"] = k; self.s.push_byte(65); self.n }
    fn end(take self, k: u64) -> u64 { self.v.len() *% 10 +% self.b.len() +% k }
}
struct D { n: u64, m: u64 }
impl Drop for D { fn drop(self) uses { Console } { Console.print("drop", self.n, self.m); } }
fn mkd(n: u64) -> D { new D { n, m: 1 } }
impl D {
    fn size(self) -> u64 { self.n }
    fn bump(mut self, k: u64) -> u64 { self.n +%= k; self.n }
}
fn see(d: D, k: u64) -> u64 { d.n *% 10 +% k }
struct Q { n: u64, m: u64 }
impl Q {
    fn size(self) -> u64 { self.n }
    fn bump(mut self, k: u64) -> u64 { self.n +%= k; self.n }
    fn end(take self, k: u64) -> u64 { self.n *% 3 +% k }
}
typestate S { Open { n: u64 }, Shut { n: u64 } }
fn open(n: u64) -> S<Open> { new S.Open { n } }
fn shut(take s: S<Open>, k: u64) -> u64 { let t = new S.Shut { n: s.n +% k }; t.n }
"""

# X is the variable, Y another one of the same kind and @ another number.
# Each kind has its constructors, and then its uses by what they need of X.
KINDS = {
    "V": {
        "new": ["[1, 2, 3]", "[@]", "[@, @]", NEW_VECTOR],
        "read": ["X.len()", "rd(X)", "rd1(X, @)", "rd2(@, X)", "bit(X.contains(@))", "X[@ % X.len()]", "X[0]", "X.get(@).unwrap_or(@)"],
        "change": ["grow(mut X)", "gr1(mut X, @)", "two(mut X, @, Y)", "X.pop().unwrap_or(0)", "!X.push(@);", "!X.clear();",
                   "!X[0] = @;", "!X[@ % X.len()] = @;", "!X[@ % X.len()] += @ % 9;", "!X[0] *= 2;", "!X[X.pop().unwrap_or(0) % X.len()] += X.len();"],
        "move": ["eat(take X)", "ea1(take X, @)", "ea2(@, take X)", "both(take X, @, take Y)", "eat(same(take X))"],
    },
    "B": {
        "new": ["[]", "Vec<u8>.with_capacity(@ % 9)"],
        "read": ["X.len()", "X[0]", "X.get(@).unwrap_or(@)", "X.clone().len()"],
        "change": ["X.pop().unwrap_or(0)", "!X.push(@ % 250);", "!X.push(@ % 250);", "!X[0] = @;", "!X[@ % X.len()] += @;"],
        "move": [],
    },
    "T": {
        "new": [NEW_MAPS["u64"]],
        "read": ["X.len()", "X.get_or(@, @)", "bit(X.has(@))", "X.get(@).unwrap_or(@)", "X[@]", "X.clone().get_or(@, @)"],
        "change": ["bit(X.remove(@))", "!X[@] = @;", "!X[@] = X.get_or(@, @) + @ % 9;", "!X[@] += @ % 9;", "!X.clear();"],
        "move": [],
    },
    "W": {
        "new": [NEW_MAPS["str"]],
        "read": ["X.len()", 'X.get_or("a", @)', 'bit(X.has("b"))', 'X.get("a").unwrap_or(@)', 'X["a"]', 'X.clone().get_or("b", @)'],
        "change": ['bit(X.remove("a"))', '!X["b"] = @;', '!X["a"] += @ % 9;', "!X.clear();"],
        "move": [],
    },
    "U": {
        "new": ["StrBuf.new()", "StrBuf.with_capacity(3)"],
        "read": ["X.len()", "X.clone().len()", 'bit(X.as_str() == "ab")', "X.as_str().byte_at_or(@, @)", "X.clone().as_str().len()"],
        "change": ["!X.push_byte(65 + @ % 26);", "!X.push_u64(@);", '!X.push_str("ab");', "!X.clear();"],
        "move": [],
    },
    "C": {
        "new": ["mk(@)"],
        "read": ["X.size()", "X.n", "X.v.len()", "X.b.len()", "X.t.get_or(@, @)", "X.v[0]", "X.b[0]", "X.v.clone().len()"],
        "change": ["X.bump(@)", "!X.v.push(@);", "!X.b.push(@ % 99);", '!X.w["z"] = @;', "!X.n = @;", "!X.n += @ % 9;",
                   "!X.v[0] = @;", "!X.v[@ % X.v.len()] += @ % 9;", "!X.b[0] += @;", "!X.t[@] = @;", "!X.t[X.n] = X.t.get_or(X.n, 0) + @ % 9;"],
        "move": ["X.end(@)"],
    },
    "D": {
        "new": ["mkd(@)", "new D { n: @, m: @ }"],
        "read": ["X.size()", "X.n", "see(X, @)"],
        "change": ["X.bump(@)", "!X.m = @;", "!X.n += @ % 9;"],
        "move": [],
    },
    "Q": {
        "new": ["new Q { n: @, m: @ }"],
        "read": ["X.size()", "X.n"],
        "change": ["X.bump(@)", "!X.m = @;", "!X.n += @ % 9;"],
        "move": ["X.end(@)"],
    },
    "S": {"new": ["open(@)"], "read": ["X.n"], "change": [], "move": ["shut(take X, @)"]},
}
TYPES = {"V": "Vec<u64>", "D": "D", "S": "S<Open>"}
ARGUMENTS = [("true", 0), ("false", 1), ("true", 2), ("false", 3), ("true", 5), ("false", 9)]


class Variable:
    def __init__(self, name, kind, changes, moves, depth):
        self.name, self.kind, self.changes, self.moves, self.depth = name, kind, changes, moves, depth


class Generator:
    """Keeps most uses legal, as a function with one wrong use hides the others."""

    def __init__(self, rng, without=""):
        self.rng = rng
        self.names = 0
        self.in_arena = False
        self.wrong = rng.choice([0, 0, 0.03, 0.1])
        self.kinds = rng.choice(["VVD", "VVVC", "VBTC", "BTWU", "VDQ", "CDBT", "VTWUC", "VVS", "VVVV", "CD"])
        self.kinds = "".join(k for k in self.kinds if k not in without)
        self.ret = rng.choice(["u64", "u64", "Result<u64, Er>", "Result<u64, Er>", "Vec<u64>"])

    def chance(self, p):
        return self.rng.random() < p

    def fresh(self, prefix):
        self.names += 1
        return f"{prefix}{self.names}"

    def number(self, scope, gone, held, depth, move=True):
        """A u64. `held` are variables that an enclosing call, assignment or loop still needs."""
        rng = self.rng
        kind = rng.randrange(13)
        if depth <= 0 or kind < 3:
            return rng.choice(["n", "n", str(rng.randrange(5)), "t"])
        if kind < 8:
            text = self.use(scope, gone, held, depth - 1, False, move)
            if text:
                return text
        if kind == 8:
            return f"one({self.number(scope, gone, held, depth - 1, move)})"
        if kind == 9 and self.ret.startswith("Result") and not self.in_arena:
            return f"risk({self.number(scope, gone, held, depth - 1, move)})?"
        if kind == 12:
            text = rng.choice(TEXT_USES).split("@")
            return text[0] + "".join(self.number(scope, gone, held, depth - 1, move) + part for part in text[1:])
        if kind == 10:
            left = self.number(scope, gone, held, depth - 1, move)
            return f"({left} +% {self.number(scope, gone, held, depth - 1, move)})"
        condition = self.condition(scope, gone, held, depth - 1, move)
        arms, ends = [], []
        for _ in range(2):
            end = set(gone)
            arms.append(self.number(scope, end, held, depth - 1, move))
            ends.append(end)
        gone |= ends[0] | ends[1]
        if self.chance(0.3):
            z = rng.choice([self.fresh("z"), "z"]) if self.chance(0.1) else self.fresh("z")
            return f"(match some(n) {{ Some({z}) => {arms[0]} +% {z}, None => {arms[1]} }})"
        return f"(if {condition} {{ {arms[0]} }} else {{ {arms[1]} }})"

    def condition(self, scope, gone, held, depth, move=True):
        rng = self.rng
        kind = rng.randrange(6)
        if kind < 2:
            return "c"
        test = f"{self.number(scope, gone, held, depth, move)} {rng.choice(['<', '>', '==', '!='])} {rng.randrange(4)}"
        if kind == 2:
            # The right operand only runs on one path.
            return f"(c {rng.choice(['&&', '||'])} {test})"
        return test

    def choose(self, scope, gone, held, need, kind=None, other=None):
        found = []
        for v in scope:
            if (kind and v.kind != kind) or v.name == other or not KINDS[v.kind][need]:
                continue
            legal = v.name not in gone
            legal = legal and (need == "read" or v.name not in held)
            legal = legal and (need != "change" or v.changes) and (need != "move" or v.moves)
            if legal or self.chance(self.wrong):
                found.append(v)
        return self.rng.choice(found) if found else None

    def use(self, scope, gone, held, depth, statement, move=True):
        rng = self.rng
        need = rng.choice(["read", "read", "change", "change", "move"] if move else ["read", "read", "change"])
        v = self.choose(scope, gone, held, need)
        if v is None:
            return None
        text = rng.choice([u for u in KINDS[v.kind][need] if statement or not u.startswith("!")] or [""])
        if not text:
            return None
        busy = set(held) | {v.name}
        if "Y" in text:
            other = self.choose(scope, gone, busy, "move" if need == "move" else "read", v.kind, v.name)
            if other is None:
                return None
            busy.add(other.name)
            text = re.sub(r"\bY\b", other.name, text)
        # An argument before the variable is done when the call takes it.
        parts = text.split("@")
        out = parts[0]
        for part in parts[1:]:
            out += self.number(scope, gone, busy, depth - 1, move) + part
        if need == "move":
            gone |= busy - set(held)
        return re.sub(r"\bX\b", v.name, out)

    def jump(self, scope, gone, held, loop):
        rng = self.rng
        if loop and (self.in_arena or self.chance(0.6)):
            return rng.choice(["break;", "continue;"])
        return f"return {self.result(scope, gone, held)};"

    def result(self, scope, gone, held):
        value = self.number(scope, gone, set(), 2)
        if self.ret == "Vec<u64>":
            v = self.choose(scope, gone, set(), "move", "V")
            if v and self.chance(0.8):
                return v.name if self.chance(0.7) else f"same(take {v.name})"
            return f"[{value}, t]"
        if self.ret.startswith("Result"):
            return self.rng.choice([f"Ok({value})", f"Ok({value})", f"risk({value})"])
        return value

    def block(self, scope, gone, held, depth, loop, count=None):
        """The lines and if the end is reached. `gone` gets what the block moves."""
        scope, lines = list(scope), []
        for _ in range(count or self.rng.randrange(1, 4)):
            lines += self.statement(scope, gone, held, depth, loop)
            if self.ended:
                break
        return lines

    def statement(self, scope, gone, held, depth, loop):
        rng = self.rng
        self.ended = False
        kind = rng.randrange(27)
        if kind >= 22:
            return self.owner(scope, gone, held, depth, loop, kind)
        if kind < 4:
            new = rng.choice(self.kinds)
            name = self.fresh("x")
            old = self.choose(scope, gone, held, "move", "V") if new == "V" and self.chance(0.4) else None
            if old:
                other = self.choose(scope, gone, set(held) | {old.name}, "move", "V", old.name)
                if other and self.chance(0.5):
                    text = f"pick(c, take {old.name}, take {other.name})"
                    gone.add(other.name)
                else:
                    text = f"same(take {old.name})"
                gone.add(old.name)
            else:
                text = rng.choice(KINDS[new]["new"])
                while "@" in text:
                    text = text.replace("@", self.number(scope, gone, held, 1), 1)
            changes = self.chance(0.85) and new != "S"
            scope.append(Variable(name, new, changes, True, depth))
            return [f"let {'mut ' if changes else ''}{name}{': Vec<u8>' if new == 'B' else ''} = {text};"]
        if kind < 11:
            text = self.use(scope, gone, held, 2, True)
            if text is None:
                return []
            return [text[1:] if text.startswith("!") else f"t = t *% 7 +% {text};"]
        if kind < 15 and depth > 0:
            lines = [f"if {self.condition(scope, gone, held, 1)} {{"]
            ends = []
            other = self.chance(0.6)
            for at in range(2 if other else 1):
                end = set(gone)
                lines += self.block(scope, end, held, depth - 1, loop)
                jumps = not self.ended and self.chance(0.3) and (loop or not self.in_arena)
                if jumps:
                    lines.append(self.jump(scope, end, held, loop))
                if not jumps and not self.ended:
                    ends.append(end)
                if at == 0 and other:
                    lines.append("} else {")
            for end in ends:
                gone |= end
            self.ended = other and not ends
            return lines + ["}"]
        if kind < 17 and depth > 0:
            subject = rng.choice(["n", "some(n)", "risk(n)", "c"])
            patterns = {
                "some(n)": ["Some(z)", "None"],
                "risk(n)": ["Ok(z)", "Err(e)"],
                "c": ["true", "false"],
            }.get(subject, ["0", "1 | 2", "_"])
            ends, arms, z = [], [], self.fresh("z")
            patterns = [re.sub(r"[ze](?=\))", z, pattern) for pattern in patterns]
            for _ in patterns:
                end = set(gone)
                arms.append(self.number(scope, end, held, 2))
                ends.append(end)
            for end in ends:
                gone |= end
            name = self.fresh("m")
            if subject == "c":
                return [f"let {name} = if c {{ {arms[0]} }} else {{ {arms[1]} }};"]
            arms = ", ".join(f"{pattern} => {arm}" for pattern, arm in zip(patterns, arms))
            return [f"let {name} = match {subject} {{ {arms} }};"]
        if kind < 20 and depth > 0:
            return self.loop(scope, gone, held, depth)
        if kind == 20 and depth > 0:
            outer, self.in_arena = self.in_arena, True
            lines = ["arena {", *self.block(scope, gone, held, depth - 1, loop), "}"]
            self.in_arena = outer
            return lines
        if kind == 21 and self.ret.startswith("Result") and not self.in_arena:
            return [f"let {self.fresh('q')} = risk({self.number(scope, gone, held, 2)})?;"]
        return ['Console.print("t", t);']

    def new(self, kind, scope, gone, held):
        text = self.rng.choice(KINDS[kind]["new"])
        while "@" in text:
            text = text.replace("@", self.number(scope, gone, held, 1), 1)
        return text

    def owner(self, scope, gone, held, depth, loop, kind):
        """A container that gets another variable, or a variable that gets another container."""
        rng = self.rng
        containers = [v for v in scope if v.kind in "VBTWU" and (v.changes or kind == 22)]
        if kind < 24:
            need = "move" if kind == 22 else "read"
            found = [v for v in scope if v.kind in ("VBTWUC" if kind == 22 else "VBTWU")]
            found = [v for v in found if self.chance(self.wrong) or (v.name not in gone and (need == "read" or (v.moves and v.name not in held)))]
            if not found:
                return []
            v, name = rng.choice(found), self.fresh("x")
            if kind == 22:
                gone.add(v.name)
            scope.append(Variable(name, v.kind, True, True, depth))
            return [f"let mut {name} = {f'take {v.name}' if kind == 22 else f'{v.name}.clone()'};"]
        containers = [v for v in containers if v.name not in held or self.chance(self.wrong)]
        if not containers:
            return []
        v = rng.choice(containers)
        others = [o for o in scope if o.kind == v.kind and o.name not in gone and o.name not in held]
        if kind < 26:
            way = rng.randrange(4)
            if way == 0 and others:
                o = rng.choice(others)
                if o.moves or self.chance(self.wrong):
                    gone.add(o.name)
                    gone.discard(v.name)
                    return [f"{v.name} = take {o.name};"]
            if way == 1 and others:
                gone.discard(v.name)
                return [f"{v.name} = {rng.choice(others).name}.clone();"]
            if way == 2 and v.kind == "V" and v.name not in gone and v.moves:
                return [f"{v.name} = same(take {v.name});"]
            text = self.new(v.kind, scope, gone, held)
            gone.discard(v.name)
            return [f"{v.name} = {text};"]
        # Each round gives the variable a value that the round can move, for it had none before.
        if depth <= 0 or v.name in gone or not v.moves:
            return []
        gone.add(v.name)
        inner, end = [*scope], set(gone)
        inner = [Variable(o.name, o.kind, o.changes, o is v, o.depth) for o in inner]
        lines = [f"let mut {self.fresh('x')} = take {v.name};", f"for {self.fresh('i')} in 0..{rng.randrange(1, 4)} {{"]
        lines.append(f"{v.name} = {self.new(v.kind, scope, end, held)};")
        end.discard(v.name)
        lines += self.block(inner, end, held, depth - 1, True, rng.randrange(1, 3))
        ended, self.ended = self.ended, False
        if not ended and v.name not in end:
            if self.chance(0.4):
                lines.append(f"if {self.condition(inner, end, held, 1)} {{ {self.leave(inner, set(end)) if self.chance(0.7) else 'continue;'} }}")
            lines.append(f"let {self.fresh('x')} = take {v.name};")
        return lines + ["}"]

    def loop(self, scope, gone, held, depth):
        rng = self.rng
        i = self.fresh("i")
        end = set(gone)
        # A move inside of the loop is only legal if the loop ends after it.
        kept = [Variable(v.name, v.kind, v.changes, self.chance(self.wrong), v.depth) for v in scope]
        body = self.block(kept, end, held, depth - 1, True, rng.randrange(1, 4))
        ended, self.ended = self.ended, False
        if not ended and self.chance(0.5):
            leaving, inner = set(end), list(scope)
            lines = self.block(inner, leaving, held, 0, True, 1)
            if not self.ended:
                lines.append(self.leave(inner, leaving))
            self.ended = False
            if lines[-1].startswith("break"):
                end |= leaving
            body += [f"if {self.condition(kept, end, held, 1)} {{", *lines, "}"]
        gone |= end
        if self.chance(0.5):
            return [f"let mut {i}: u64 = 0;", f"while {i} < {rng.randrange(1, 4)} {{", f"{i} += 1;", *body, "}"]
        bound = rng.choice(["3", "n % 4", "2"])
        return [f"for {i} in 0..{bound} {{", *body, "}"]

    def leave(self, scope, gone):
        return "break;" if self.in_arena or self.chance(0.5) else f"return {self.result(scope, gone, set())};"

    def function(self):
        rng = self.rng
        scope, params, calls, before = [], [], [], []
        for at in range(rng.randrange(0, 3)):
            kind = rng.choice([k for k in self.kinds if k in TYPES] or ["V"])
            way = {"V": rng.choice(["take ", "mut ", ""]), "D": "", "S": "take "}[kind]
            name = self.fresh("p")
            params.append(f"{way}{name}: {TYPES[kind]}")
            scope.append(Variable(name, kind, kind == "V" and way != "", way == "take ", 9))
            before.append(f"let {'mut ' if way == 'mut ' else ''}a{at} = {'mkd(4)' if kind == 'D' else 'open(3)' if kind == 'S' else '[4, 5]'};")
            calls.append(f"{way}a{at}")
        gone = set()
        lines = self.block(scope, gone, set(), 3, False, rng.randrange(3, 8))
        # The names of the block are not in `scope`, so the result uses only parameters.
        states = [v.name for v in scope if v.kind == "S" and v.name not in gone]
        states = [] if self.ended else states
        lines += [f"t +%= shut(take {s}, 1);" for s in states if not self.chance(self.wrong)]
        gone |= set(states)
        result = "" if self.ended else self.result(scope, gone, set())
        text = f"fn f({', '.join([*params, 'c: bool', 'n: u64'])}) -> {self.ret} uses {{ Console }} {{\n"
        return text + "\n".join(["let mut t: u64 = 1;", *lines, result]) + "\n}\n", before, calls

    def program(self):
        function, before, calls = self.function()
        lines = ["module case", COMMON + function]
        for at, (c, n) in enumerate(ARGUMENTS):
            call = f"f({', '.join([*calls, c, str(n)])})"
            lines.append(f"fn run{at}() uses {{ Console }} {{")
            lines += before
            if self.ret == "Vec<u64>":
                lines.append(f'let r = {call}; Console.print("result", r.len(), if r.len() > 0 {{ r[0] }} else {{ 0 }});')
            elif self.ret.startswith("Result"):
                lines.append(f'let r = match {call} {{ Ok(v) => v, Err(e) => 77 }}; Console.print("result", r);')
            else:
                lines.append(f'Console.print("result", {call});')
            lines += [f'Console.print("left", a{i}.len());' for i, call in enumerate(calls) if call.startswith(("mut", "a")) and "[4, 5]" in before[i]]
            lines.append("}")
        lines.append(f"fn main() -> u64 uses {{ Console, Io }} {{ let from = {START};")
        lines += [f'if from <= {at} {{ Console.print("run", {at}); run{at}(); }}' for at in range(len(ARGUMENTS))]
        # A field with the name of its value is `n`, not `n: n`.
        return re.sub(r"\b(n|m): \1(?=,| \})", r"\1", "\n".join(lines + ["0 }"]) + "\n")


CREATE = ["vec_new", "vec_with_capacity", "vec_u8_new", "vec_u8_with_capacity", "map_new", "smap_new", "strbuf_new", "strbuf_with_capacity"]
CLONE = ["vec_clone", "vec_u8_clone", "map_clone", "smap_clone", "strbuf_clone"]
DROP = ["vec_drop", "vec_u8_drop", "map_drop", "smap_drop", "strbuf_drop"]


def trace():
    """C functions that keep a list of the containers between the program and its runtime."""
    lines = ["""
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static struct { void *at; const char *kind; } live[65536];
static unsigned count;
static void *keep(void *v, const char *kind) {
    if (count == 65536) abort();
    live[count].at = v;
    live[count++].kind = kind;
    return v;
}
static int release(void *v, const char *kind) {
    if (!v) return 0;
    for (unsigned i = count; i-- > 0;)
        if (live[i].at == v) {
            if (strcmp(live[i].kind, kind)) { printf("WRONG DROP %s as %s\\n", live[i].kind, kind); fflush(stdout); _Exit(96); }
            live[i] = live[--count];
            return 1;
        }
    printf("RELEASED TWICE %s\\n", kind); fflush(stdout); _Exit(98);
}
__attribute__((destructor)) static void end(void) { for (unsigned i = 0; i < count; i++) printf("NOT RELEASED %s\\n", live[i].kind); fflush(stdout); }
"""]
    for name in CREATE:
        kind = re.sub(r"_(new|with_capacity)$", "", name)
        sized = name.endswith("capacity")
        given, passed = ("uint64_t n", "n") if sized else ("void", "")
        lines.append(f"extern void *axiom_{name}({given});\nvoid *trace_{name}({given}) {{ return keep(axiom_{name}({passed}), \"{kind}\"); }}")
    for name in CLONE:
        kind = name.removesuffix("_clone")
        lines.append(f"extern void *axiom_{name}(void *);\nvoid *trace_{name}(void *v) {{ return keep(axiom_{name}(v), \"{kind}\"); }}")
    for name in DROP:
        kind = name.removesuffix("_drop")
        lines.append(f"extern void axiom_{name}(void *);\nvoid trace_{name}(void *v) {{ if (release(v, \"{kind}\")) axiom_{name}(v); }}")
    return "\n".join(lines)


class Case:
    def __init__(self, options, number):
        self.options, self.number = options, number
        self.rng = random.Random(f"{options.seed}-{number}")
        self.stats, self.findings, self.strict = collections.Counter(), [], []

    def call(self, *args, timeout=60):
        try:
            done = subprocess.run([str(a) for a in args], capture_output=True, text=True, errors="replace", cwd=ROOT, timeout=timeout)
            return done.returncode, done.stdout + done.stderr
        except subprocess.TimeoutExpired:
            return None, ""

    def report(self, kind, program, detail):
        self.stats[kind] += 1
        path = Path(self.options.keep) / f"{self.options.seed}-{self.number}-{kind}.ax"
        path.write_text(program + "".join(f"// {line}\n" for line in detail.splitlines()))
        self.findings.append(f"{kind}: case {self.number}, {path}")

    def execute(self, folder):
        program = Generator(self.rng, self.options.without).program()
        source, ir = folder / "case.ax", folder / "case.ll"
        source.write_text(program)
        code, mine = self.call(self.options.stage1, "--llvm", source, ir)
        rust_code, rust = self.call(self.options.axiom, "check", source)
        if code is None or rust_code is None:
            self.stats["time limit"] += 1
            return
        mine = mine.strip()
        reason = " ".join(re.findall(r"✗ (.*)", rust)) or rust.strip()[:300]
        if code not in (0, 2, 3):
            self.report("crash", program, mine)
        elif (rust_code == 0) != (code == 0):
            if code == 0:
                self.report("accepted", program, f"Rust: {reason}")
            else:
                self.stats["refused by the bootstrap compiler only"] += 1
                message = re.sub(r"`[a-z]+\d+`", "`x`", re.sub(r"^.*?case:\d+:\d+: ", "", mine.split("\n")[0]))
                self.strict.append((message, self.number))
        elif code != 0:
            self.stats["refused by both"] += 1
            self.stats["  " + (re.search(r"\[([A-Z_]+)\]", reason) or re.search(r"(.{0,90})", reason)).group(1)] += 1
        else:
            self.stats["accepted by both"] += 1
            self.run(folder, program)

    def run(self, folder, program):
        ir, binary, source = folder / "case.ll", folder / "case", folder / "case.ax"
        text = ir.read_text()
        for name in CREATE + CLONE + DROP:
            text = text.replace(f"@axiom_{name}(", f"@trace_{name}(")
        # Without the attribute AddressSanitizer leaves the code of a function alone.
        text = re.sub(r"^(define [^\n]*?\))([^\n()]*)\{$", r"\1 sanitize_address\2{", text, flags=re.M)
        ir.write_text(text)
        link = ["-Wl,-dead_strip"] if sys.platform == "darwin" else ["-Wl,--gc-sections", "-pthread", "-lm"]
        code, out = self.call(
            "clang", "-O1", "-g0", "-w", "-Wno-override-module", "-fsanitize=address",
            *self.options.objects, ir, "-o", binary, *link, timeout=120,
        )
        if code != 0:
            self.report("bad-ir", program, out)
            return
        start = 0
        while start < len(ARGUMENTS):
            code, native = self.call(binary, start, timeout=30)
            source.write_text(program.replace(START, str(start)))
            _, rust = self.call(self.options.axiom, "run", source)
            if code is None:
                self.stats["time limit"] += 1
                return
            if self.options.native and start == 0:
                _, compiled = self.call(self.options.axiom, "build", source, "-o", folder / "rust", "--run", timeout=120)
                pattern = r"^(?:drop|t|run|result|left) .*$"
                if re.findall(pattern, compiled, re.M) != re.findall(pattern, rust, re.M):
                    self.report("rust-native", program, f"native:\n{compiled[-3000:]}\ninterpreter:\n{rust[:3000]}")
                    return
            problem = re.search(r"AddressSanitizer: .*|RELEASED TWICE.*|WRONG DROP.*", native)
            pattern = r"^(?:drop|t|run|result|left) .*$"
            shown, expected = re.findall(pattern, native, re.M), re.findall(pattern, rust, re.M)
            if problem:
                self.report("memory", program, f"from {start}\n{native[:3000]}")
                return
            if shown != expected:
                self.report("miscompile", program, f"from {start}\nself:\n{native[:3000]}\nRust:\n{rust[:3000]}")
                return
            if code == 0:
                leaks = re.findall(r"^NOT RELEASED .*$", native, re.M)
                if leaks:
                    self.report("leak", program, "\n".join(leaks))
                self.stats["runs to the end"] += 1
                return
            start = 1 + int([line for line in shown if line.startswith("run")][-1].split()[1])
            self.stats["runs that stop"] += 1


def work(job):
    options, number = job
    case = Case(options, number)
    with tempfile.TemporaryDirectory(prefix="axiom-own-") as folder:
        case.execute(Path(folder))
    return case.stats, case.findings, case.strict


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("axiom", type=Path)
    parser.add_argument("stage1", type=Path)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--seconds", type=int, default=90)
    parser.add_argument("--count", type=int, help="run this many cases instead")
    parser.add_argument("--first", action="store_true", help="stop at the first finding")
    parser.add_argument("--only", type=int, help="run just this case")
    parser.add_argument("--show", action="store_true", help="print the program of --only")
    parser.add_argument("--jobs", type=int, default=max(1, (os.cpu_count() or 2) - 2))
    parser.add_argument("--keep", default=str(ROOT / "target" / "ownership-fuzz"))
    parser.add_argument("--without", default="", help="letters of KINDS with a known problem")
    parser.add_argument("--native", action="store_true", help="also compare the native code of Rust with its interpreter")
    parser.add_argument("--verbose", action="store_true", help="count each reason of a refusal")
    options = parser.parse_args()
    if options.only is not None and options.show:
        print(Generator(random.Random(f"{options.seed}-{options.only}"), options.without).program())
        return 0
    options.axiom, options.stage1 = options.axiom.resolve(), options.stage1.resolve()
    Path(options.keep).mkdir(parents=True, exist_ok=True)
    stats, findings, strict = collections.Counter(), [], collections.defaultdict(list)
    with tempfile.TemporaryDirectory(prefix="axiom-own-") as folder:
        (Path(folder) / "trace.c").write_text(trace())
        options.objects = []
        for unit in ("runtime/axiom_core.c", "runtime/ax_bytes_hw.c", f"{folder}/trace.c"):
            options.objects.append(f"{folder}/{Path(unit).stem}.o")
            flags = ["-O1", "-w", "-fsanitize=address", "-ffunction-sections", "-fdata-sections"]
            subprocess.run(["clang", *flags, "-c", unit, "-o", options.objects[-1]], cwd=ROOT, check=True)
        end, number = time.monotonic() + options.seconds, 0
        last = options.count if options.count is not None else sys.maxsize
        if options.only is not None:
            number, last = options.only, options.only + 1
        timed = options.count is None and options.only is None
        first = number
        with concurrent.futures.ThreadPoolExecutor(options.jobs) as pool:
            waiting = set()
            while True:
                if options.first and findings:
                    last = number
                while number < last and len(waiting) < 2 * options.jobs and (not timed or time.monotonic() < end):
                    waiting.add(pool.submit(work, (options, number)))
                    number += 1
                if not waiting:
                    break
                done, waiting = concurrent.futures.wait(waiting, return_when=concurrent.futures.FIRST_COMPLETED)
                for future in done:
                    counts, found, refused = future.result()
                    stats.update(counts)
                    findings += found
                    for message, at in refused:
                        strict[message].append(at)
                    for line in found:
                        print(line, flush=True)
    for name, count in stats.most_common():
        if options.verbose or not name.startswith("  "):
            print(f"{count:8} {name}")
    if options.verbose:
        for message, cases in sorted(strict.items(), key=lambda item: -len(item[1])):
            print(f"{len(cases):8} only refused here, as in case {cases[0]}: {message}")
    print(f"{number - first} cases, {len(findings)} findings, seed {options.seed}")
    return 1 if findings else 0


if __name__ == "__main__":
    sys.exit(main())
