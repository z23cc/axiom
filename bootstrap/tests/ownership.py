#!/usr/bin/env python3
"""Owned variables in every place where a program can use them twice.

Each case is a small function with one owned variable X. In the first group a call
holds X while one of its arguments uses X again. In the second group a use of X
in some place comes before another use. `ownership.txt` has a line for each variable
and place, with one word for each case in the order of `cases`: `-` if Rust refuses
it, `.` if only the bootstrap compiler refuses it, or else a digest of what it prints.

    ownership.py COMPILER              compare the bootstrap compiler with the file
    ownership.py COMPILER --rust AXIOM also compare the Rust compiler with the file
    ownership.py COMPILER --rust AXIOM --write
    ownership.py COMPILER --rust AXIOM --all    every pair of uses, not in the file

A case that Rust refuses must never pass. The functions that both accept run with
every argument. They must print what Rust prints, and release each vector and
resource once.
"""

import argparse
import concurrent.futures
import hashlib
import itertools
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TABLE = Path(__file__).with_suffix(".txt")

COMMON = """
enum Er { Large }
struct Two { a: u64, b: u64 }
struct In { n: u64 }
fn risk(n: u64) -> Result<u64, Er> { if n > 2 { return Err(Er.Large); } Ok(n) }
fn some(n: u64) -> Option<u64> { if n > 2 { return None; } Some(n) }
fn one(n: u64) -> u64 { n + 1 }
fn add(a: u64, b: u64) -> u64 { a * 10 + b }
fn bit(b: bool) -> u64 { if b { 1 } else { 0 } }
fn got(r: Result<u64, Er>) -> u64 { match r { Ok(v) => v, Err(e) => 77 } }
"""

# Declarations of a family, then the uses of X as a u64, then the calls that hold X
# while @ is evaluated. Each call ends in a `let r`.
VECTOR = (
    """
fn eat(take v: Vec<u64>) -> u64 { v.len() }
fn grow(mut v: Vec<u64>) -> u64 { v.push(1); v.len() }
fn rd(v: Vec<u64>) -> u64 { v.len() }
fn rd1(v: Vec<u64>, n: u64) -> u64 { v.len() * 10 + n }
fn rd2(n: u64, v: Vec<u64>) -> u64 { v.len() * 10 + n }
fn rd3(v: Vec<u64>, n: u64, w: Vec<u64>) -> u64 { v.len() * 100 + n * 10 + w.len() }
fn gr1(mut v: Vec<u64>, n: u64) -> u64 { v.push(n); v.len() * 10 + n }
fn gr2(n: u64, mut v: Vec<u64>) -> u64 { v.push(n); v.len() * 10 + n }
fn two1(mut v: Vec<u64>, n: u64, w: Vec<u64>) -> u64 { v.push(n); v.len() * 10 + w.len() }
fn two2(w: Vec<u64>, n: u64, mut v: Vec<u64>) -> u64 { v.push(n); v.len() * 10 + w.len() }
fn two3(mut v: Vec<u64>, n: u64, mut w: Vec<u64>) -> u64 { v.push(n); w.push(n); v.len() * 10 + w.len() }
fn two4(take v: Vec<u64>, n: u64, w: Vec<u64>) -> u64 { v.push(n); v.len() * 10 + w.len() }
fn two5(w: Vec<u64>, n: u64, take v: Vec<u64>) -> u64 { v.push(n); v.len() * 10 + w.len() }
fn two6(take v: Vec<u64>, n: u64, take w: Vec<u64>) -> u64 { v.push(n); v.len() * 10 + w.len() }
fn ea1(take v: Vec<u64>, n: u64) -> u64 { v.push(n); v.len() * 10 + n }
fn ea2(n: u64, take v: Vec<u64>) -> u64 { v.push(n); v.len() * 10 + n }
""",
    {
        "read": "X.len()",
        "lend": "rd(X)",
        "index": "X[0]",
        "write": "X.pop().unwrap_or(0)",
        "change": "grow(mut X)",
        "move": "eat(take X)",
    },
    {
        "method": "let r = bit(X.contains(@));",
        "index": "let r = X[@ % 2];",
        "push": "X.push(@); let r = 1;",
        "set": "X[0] = @; let r = 1;",
        "lend_first": "let r = rd1(X, @);",
        "lend_last": "let r = rd2(@, X);",
        "lend_twice": "let r = rd3(X, @, X);",
        "change_lend": "let r = two1(mut X, @, X);",
        "lend_change": "let r = two2(X, @, mut X);",
        "change_twice": "let r = two3(mut X, @, mut X);",
        "take_lend": "let r = two4(take X, @, X);",
        "lend_take": "let r = two5(X, @, take X);",
        "take_twice": "let r = two6(take X, @, take X);",
        "change_first": "let r = gr1(mut X, @);",
        "change_last": "let r = gr2(@, mut X);",
        "take_first": "let r = ea1(take X, @);",
        "take_last": "let r = ea2(@, take X);",
    },
)
CONTAINER = (
    """
struct C { v: Vec<u64>, t: StrBuf, d: Vec<u8>, m: Map<u64, u64>, s: Map<str, u64>, n: u64 }
fn mk() -> C {
    new C { v: [], t: StrBuf.new(), d: Vec<u8>.with_capacity(2), m: Map<u64, u64>.new(), s: Map<str, u64>.new(), n: 3 }
}
impl C {
    fn size(self) -> u64 { self.v.len() + self.n }
    fn bump(mut self) -> u64 { self.v.push(7); self.t.push_byte(65); self.d.push(1); self.m[self.n] = 1; self.s["k"] = 1; self.n += 1; self.n }
    fn end(take self) -> u64 { self.v.len() * 10 + self.n }
    fn size1(self, k: u64) -> u64 { self.v.len() * 100 + self.n * 10 + k }
    fn bump1(mut self, k: u64) -> u64 { self.v.push(k); self.n += k; self.n }
    fn end1(take self, k: u64) -> u64 { self.v.len() * 100 + self.n * 10 + k }
}
""",
    {
        "read": "X.size()",
        "field": "X.n",
        "part": "X.v.len()",
        "write": "X.bump()",
        "pop": "X.v.pop().unwrap_or(0)",
        "move": "X.end()",
    },
    {
        "method": "let r = X.size1(@);",
        "change": "let r = X.bump1(@);",
        "part": "X.v.push(@); let r = 1;",
        "text": "X.t.push_byte(@ % 90); let r = 1;",
        "take": "let r = X.end1(@);",
        "scalar": "let r = add(X.n, @);",
        "assign": "X.n = @; let r = 1;",
        "compound": "X.n += @; let r = 1;",
    },
)
RESOURCE = (
    """
struct D { n: u64, m: u64 }
impl Drop for D { fn drop(self) uses { Console } { Console.print("drop", self.n, self.m); } }
fn mk() -> D { new D { n: 3, m: 1 } }
impl D {
    fn size(self) -> u64 { self.n }
    fn bump(mut self) -> u64 { self.n += 1; self.n }
    fn size1(self, k: u64) -> u64 { self.n * 10 + k }
    fn bump1(mut self, k: u64) -> u64 { self.n += k; self.n }
}
fn see(d: D) -> u64 { d.n * 2 }
fn see1(d: D, k: u64) -> u64 { d.n * 10 + k }
fn see3(d: D, k: u64, e: D) -> u64 { d.n * 10 + k + e.n }
fn see2(k: u64, d: D) -> u64 { d.n * 10 + k }
""",
    {"read": "X.size()", "field": "X.n", "lend": "see(X)", "write": "X.bump()"},
    {
        "method": "let r = X.size1(@);",
        "change": "let r = X.bump1(@);",
        "lend_first": "let r = see1(X, @);",
        "lend_last": "let r = see2(@, X);",
        "lend_twice": "let r = see3(X, @, X);",
        "scalar": "let r = add(X.n, @);",
        "assign": "X.m = @; let r = 1;",
        "compound": "X.n += @; let r = 1;",
    },
)
PLAIN = (
    """
struct Q { n: u64, m: u64, i: In }
struct W { q: Q, k: u64 }
fn mk() -> Q { new Q { n: 3, m: 1, i: new In { n: 4 } } }
fn in1(i: In, k: u64) -> u64 { i.n * 10 + k }
impl Q {
    fn size(self) -> u64 { self.n }
    fn bump(mut self) -> u64 { self.n += 1; self.n }
    fn end(take self) -> u64 { self.n * 3 }
    fn size1(self, k: u64) -> u64 { self.n * 10 + k }
    fn bump1(mut self, k: u64) -> u64 { self.n += k; self.n }
    fn end1(take self, k: u64) -> u64 { self.n * 10 + k }
}
fn see(d: Q) -> u64 { d.n * 2 }
fn see1(d: Q, k: u64) -> u64 { d.n * 10 + k }
fn see3(d: Q, k: u64, e: Q) -> u64 { d.n * 10 + k + e.n }
fn see2(k: u64, d: Q) -> u64 { d.n * 10 + k }
""",
    {"read": "X.size()", "field": "X.n", "lend": "see(X)", "write": "X.bump()", "move": "X.end()"},
    {
        "method": "let r = X.size1(@);",
        "change": "let r = X.bump1(@);",
        "take": "let r = X.end1(@);",
        "part": "let r = in1(X.i, @);",
        "pack": "let w = new W { q: X, k: @ }; let r = w.q.n * 10 + w.k;",
        "lend_first": "let r = see1(X, @);",
        "lend_last": "let r = see2(@, X);",
        "lend_twice": "let r = see3(X, @, X);",
        "scalar": "let r = add(X.n, @);",
        "assign": "X.m = @; let r = 1;",
        "compound": "X.n += @; let r = 1;",
    },
)
STATE = (
    """
typestate S { Raw { n: u64 }, Open { n: u64 }, Shut { n: u64 } }
fn raw() -> S<Raw> { new S.Raw { n: 3 } }
fn mk() -> S<Open> { new S.Open { n: 3 } }
fn shut(take s: S<Open>) -> S<Shut> { new S.Shut { n: s.n + 1 } }
fn eat(take s: S<Open>) -> u64 { let t = new S.Shut { n: s.n + 1 }; t.n }
fn eat2(take s: S<Open>, k: u64, take w: S<Open>) -> u64 { let t = new S.Shut { n: s.n + k }; let z = new S.Shut { n: w.n }; t.n + z.n }
fn ea1(take s: S<Open>, k: u64) -> u64 { let t = new S.Shut { n: s.n * 10 + k }; t.n }
fn ea2(k: u64, take s: S<Open>) -> u64 { let t = new S.Shut { n: s.n * 10 + k }; t.n }
fn pick(take s: S<Raw>, k: u64) -> S<Open> | S<Shut> {
    if k > 1 { return new S.Shut { n: s.n }; }
    new S.Open { n: s.n + 5 }
}
""",
    {"field": "X.n", "move": "eat(take X)"},
    {
        "take_first": "let r = ea1(take X, @);",
        "take_last": "let r = ea2(@, take X);",
        "take_twice": "let r = eat2(take X, @, take X);",
        "scalar": "let r = add(X.n, @);",
        "build": "let w = new S.Shut { n: X.n + @ }; let r = w.n;",
    },
)
MAP = (
    "",
    {"read": "X.len()", "write": "bit(X.remove(1))"},
    {"method": "let r = bit(X.has(@));", "change": "X[1] = @; let r = 1;"},
)
TEXTS = (
    "",
    {"read": "X.len()", "write": "bit(X.remove(key))"},
    {"method": "let r = X.get_or(key, @);", "change": "X[key] = @; let r = 1;"},
)
BYTES = (
    "",
    {"read": "X.len()", "write": "X.pop().unwrap_or(0)"},
    {"change": "X.push(@ % 200); let r = 1;"},
)
BUFFER = ("", {"read": "X.len()"}, {"change": "X.push_u64(@); let r = 1;"})

# How X comes into the function: the family, the declaration around the body, the
# statements before it and the text that calls it. # stands for the number of the case.
ORIGINS = {
    "vector": (VECTOR, None, "let mut x = [1, 2, 3];", "case#(c, n)"),
    "vector_take": (VECTOR, "fn case#(take x: Vec<u64>, c: bool, n: u64) -> <ret> { <body> }", "", "case#(take [1, 2, 3], c, n)"),
    "vector_mut": (VECTOR, "fn case#(mut x: Vec<u64>, c: bool, n: u64) -> <ret> { <body> }", "", "case#(mut y, c, n)"),
    "vector_ref": (VECTOR, "fn case#(x: Vec<u64>, c: bool, n: u64) -> <ret> { <body> }", "", "case#(y, c, n)"),
    "container": (CONTAINER, None, "let mut x = mk();", "case#(c, n)"),
    "container_self": (CONTAINER, "impl C { fn case#(self, c: bool, n: u64) -> <ret> { <body> } }", "", "y.case#(c, n)"),
    "container_mut": (CONTAINER, "impl C { fn case#(mut self, c: bool, n: u64) -> <ret> { <body> } }", "", "y.case#(c, n)"),
    "container_take": (CONTAINER, "impl C { fn case#(take self, c: bool, n: u64) -> <ret> { <body> } }", "", "y.case#(c, n)"),
    "resource": (RESOURCE, None, "let mut x = mk();", "case#(c, n)"),
    "resource_ref": (RESOURCE, "fn case#(x: D, c: bool, n: u64) -> <ret> { <body> }", "", "case#(y, c, n)"),
    "plain": (PLAIN, None, "let mut x = mk();", "case#(c, n)"),
    "state": (STATE, None, "let x = mk();", "case#(c, n)"),
    "state_take": (STATE, "fn case#(take x: S<Open>, c: bool, n: u64) -> <ret> { <body> }", "", "case#(take y, c, n)"),
    "state_union": (STATE, None, "let u = pick(take y, n);", "case#(c, n)"),
    "map": (MAP, None, "let mut x = Map<u64, u64>.new();", "case#(c, n)"),
    "map_typed": (MAP, None, "let mut x = Map<u64, u64>.new();", "case#(c, n)"),
    "texts": (TEXTS, None, 'let key = "a"; let mut x = Map<str, u64>.new();', "case#(c, n)"),
    "bytes": (BYTES, None, "let mut x: Vec<u8> = []; x.push(3); x.push(4);", "case#(c, n)"),
    "buffer": (BUFFER, None, "let mut x = StrBuf.new();", "case#(c, n)"),
}
SETUP = {
    "vector_mut": "let mut y = [1, 2, 3];",
    "vector_ref": "let y = [1, 2, 3];",
    "container_self": "let y = mk();",
    "container_mut": "let mut y = mk();",
    "container_take": "let y = mk();",
    "resource_ref": "let y = mk();",
    "state_take": "let y = mk();",
}

# A is the first use and B the second one. A place with `?` returns a Result.
PLACES = {
    "sequence": "let a = A; let b = B; a * 100 + b",
    "operator": "A * 100 + B",
    "branch": "if c { let _a = A; } let b = B; b",
    "other_branch": "if c { } else { let _a = A; } let b = B; b",
    "both_branches": "if c { let _a = A; } else { let _b = A; } let b = B; b",
    "branch_returns": "if c { let a = A; return a; } let b = B; b",
    "other_returns": "if c { let _a = A; } else { return 5; } let b = B; b",
    "if_value": "let a = if c { A } else { 9 }; let b = B; a * 100 + b",
    "if_values": "let a = if c { A } else { B }; a",
    "condition": "if A > 1 { let b = B; return b; } 4",
    "and": "if c && A > 1 { return 6; } let b = B; b",
    "or": "if c || A > 1 { return 6; } let b = B; b",
    "while": "let mut i: u64 = 0; let mut s: u64 = 0; while i < 2 { i += 1; s += A; } let b = B; s * 100 + b",
    "while_guard": "let mut i: u64 = 0; while i < 2 && A > 0 { i += 1; } let b = B; b",
    "while_break": "let mut s: u64 = 0; while s < 1 { s += A; if s < 99 { break; } } let b = B; s * 100 + b",
    "while_returns": "let mut i: u64 = 0; while i < n { i += 1; let a = A; return a; } let b = B; b",
    "for": "let mut s: u64 = 0; for i in 0..2 { s += A + i; } let b = B; s * 100 + b",
    "for_break": "let mut s: u64 = 0; for i in 0..2 { s += A; break; } let b = B; s * 100 + b",
    "for_continue": "let mut s: u64 = 0; for i in 0..3 { if i == 1 { continue; } s += A; } let b = B; s * 100 + b",
    "for_bound": "let mut s: u64 = 0; for i in 0..A { s += i; } let b = B; s * 100 + b",
    "match_arm": "let a = match n { 0 => A, 1 => 8, _ => 9 }; let b = B; a * 100 + b",
    "match_arms": "let a = match n { 0 => A, 1 => B, _ => 9 }; a",
    "match_some": "let a = match some(n) { Some(z) => A + z, None => 9 }; let b = B; a * 100 + b",
    "match_ok": "let a = match risk(n) { Ok(z) => A + z, Err(e) => 9 }; let b = B; a * 100 + b",
    "match_err": "let a = match risk(n) { Ok(z) => z, Err(e) => A }; let b = B; a * 100 + b",
    "match_subject": "let a = match A { 0 => 1, 3 => B, _ => 9 }; a",
    "match_tail": "match n { 0 => A, _ => B }",
    "question_after": "let a = A; let q = risk(n)?; let b = B; Ok(a * 100 + b + q)",
    "question_between": "Ok(A * 100 + risk(n)? * 10 + B)",
    "question_operand": "let q = risk(A)?; let b = B; Ok(q * 100 + b)",
    "format": 'let t = f"{A} {B}"; t.len()',
    "returned": "if n < 99 { return A * 100 + B; } 0",
    "literal": "let t = new Two { a: A, b: B }; t.a * 100 + t.b",
    "elements": "let t = [A, B]; t[0] * 100 + t[1]",
    "arena": "arena { let _a = A; } let b = B; b",
    "nested_block": "if c { if n > 0 { let _a = A; } } let b = B; b",
}
# What becomes of X itself.
VALUES = {
    "vector": ("Vec<u64>", "rd(y)"),
    "vector_take": ("Vec<u64>", "rd(y)"),
    "vector_mut": ("Vec<u64>", "rd(y)"),
    "vector_ref": ("Vec<u64>", "rd(y)"),
    "container": ("C", "y.size()"),
    "container_self": ("C", "y.size()"),
    "container_take": ("C", "y.size()"),
    "resource": ("D", "y.size()"),
    "resource_ref": ("D", "y.size()"),
    "plain": ("Q", "y.size()"),
    "state": ("S<Open>", "y.n"),
    "state_take": ("S<Open>", "y.n"),
}
GIVEN = {
    "give": "{use} X",
    "give_branch": "{use} if c {{ return X; }} {new}",
    "give_loop": "{use} let mut i: u64 = 0; while i < n {{ i += 1; if i == 2 {{ return X; }} }} {new}",
    "give_other": "{use} let other = {new}; if c {{ return other; }} X",
}
NEW = {"Vec<u64>": "[5]", "C": "mk()", "D": "mk()", "Q": "mk()", "S<Open>": "mk()"}


class Case:
    def __init__(self, origin, name, body, ret="u64", probe=None):
        self.origin, self.name, self.body, self.ret, self.probe = origin, f"{origin} {name}", body, ret, probe

    def function(self, number):
        family, wrapper, before, _ = ORIGINS[self.origin]
        body = self.body
        if self.origin == "state_union":
            # The body runs in an arm, where X is the state that the match has found.
            body = f"match u {{ S.Open as x => {body}, S.Shut => 2 }}"
            before = "let y = raw(); " + before
        owner = "self" if wrapper and "self" in wrapper else "x"
        body = re.sub(r"\bX\b", owner, f"{before} {body}")
        shell = wrapper or "fn case#(c: bool, n: u64) -> <ret> { <body> }"
        uses = " uses { Console }" if family is RESOURCE and self.origin == "resource" else ""
        return shell.replace("<ret>", self.ret + uses).replace("<body>", body).replace("#", str(number))

    def calls(self, number):
        """One function that runs the case for given arguments."""
        call = ORIGINS[self.origin][3].replace("#", str(number))
        uses = " uses { Console }" if ORIGINS[self.origin][0] is RESOURCE else ""
        setup = SETUP.get(self.origin, "")
        if self.ret.startswith("Result"):
            value = f"got({call})"
        elif self.probe:
            value = self.probe
            return f"fn run{number}(c: bool, n: u64) -> u64{uses} {{ {setup.replace(' y ', ' z ')} let y = {re.sub(r'(?<![a-z])y(?![a-z])', 'z', call)}; {value} }}"
        else:
            value = call
        return f"fn run{number}(c: bool, n: u64) -> u64{uses} {{ {setup} {value} }}"


# The uses that stand for the others in the second group.
CHOSEN = {"read", "lend", "write", "change", "move"}


def cases(everything=False):
    for origin, (family, _, _, _) in ORIGINS.items():
        _, uses, holds = family
        union = origin == "state_union"
        for (hold, text), (use, expr) in itertools.product(holds.items(), uses.items()):
            if union:
                continue
            yield Case(origin, f"{hold} ({use})", f"{text.replace('@', expr)} r")
            yield Case(origin, f"{hold} (one {use})", f"{text.replace('@', f'one({expr})')} r")
            yield Case(origin, f"{hold} then {use}", f"{text.replace('@', 'n')} let b = {expr}; r * 1000 + b")
        chosen = {k: v for k, v in uses.items() if everything or k in CHOSEN or (k == "field" and family is STATE)}
        for (place, text), (first, a), (second, b) in itertools.product(PLACES.items(), chosen.items(), chosen.items()):
            if union and place not in ("operator", "match_tail", "if_values"):
                continue
            if union:
                text = {"operator": text, "match_tail": "(match n { 0 => A, _ => B })", "if_values": "(if c { A } else { B })"}[place]
            ret = "Result<u64, Er>" if "?" in text else "u64"
            body = re.sub(r"\b[AB]\b", lambda m: a if m.group() == "A" else b, text)
            yield Case(origin, f"{place} {first} {second}", body, ret)
        if origin in VALUES:
            ty, probe = VALUES[origin]
            for (place, text), (use, expr) in itertools.product(GIVEN.items(), {"": "", **chosen}.items()):
                before = f"let _a = {expr};" if expr else ""
                yield Case(origin, f"{place} {use}".strip(), text.format(use=before, new=NEW[ty]), ty, probe)


TRACE = r"""
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
static struct { void *value; const char *kind; } live[4096];
static unsigned count;
static void *keep(void *v, const char *kind) {
    if (count == 4096) abort();
    live[count].kind = kind;
    return live[count++].value = v;
}
static int release(void *v, const char *kind) {
    if (!v) return 0;
    for (unsigned i = 0; i < count; i++)
        if (live[i].value == v) { live[i] = live[--count]; return 1; }
    printf("RELEASED TWICE: %s\n", kind);
    fflush(stdout);
    _Exit(98);
}
#define TRACED(kind) \
    extern void *axiom_##kind##_new(void); \
    extern void *axiom_##kind##_with_capacity(uint64_t); \
    extern void axiom_##kind##_drop(void *); \
    void *trace_##kind##_new(void) { return keep(axiom_##kind##_new(), #kind); } \
    void *trace_##kind##_with_capacity(uint64_t n) { return keep(axiom_##kind##_with_capacity(n), #kind); } \
    void trace_##kind##_drop(void *v) { if (release(v, #kind)) axiom_##kind##_drop(v); }
TRACED(vec)
TRACED(vec_u8)
TRACED(map)
TRACED(smap)
TRACED(strbuf)
__attribute__((destructor)) static void end(void) {
    if (!count) return;
    printf("NOT RELEASED: %u, the last one is a %s\n", count, live[count - 1].kind);
    fflush(stdout);
    _Exit(97);
}
"""
ARGUMENTS = [("true", 0), ("false", 0), ("true", 1), ("false", 2), ("true", 9), ("false", 9)]


def call(*args, timeout=60):
    done = subprocess.run([str(a) for a in args], capture_output=True, text=True, cwd=ROOT, timeout=timeout)
    return done.returncode, done.stdout + done.stderr


def module(numbered, main):
    families = []
    for _, case in numbered:
        text = ORIGINS[case.origin][0][0]
        if text not in families:
            families.append(text)
    return "\n".join(["module own", COMMON, *families, *(c.function(n) for n, c in numbered), main])


class Runner:
    def __init__(self, options, folder):
        self.options, self.folder = options, Path(folder)

    def path(self, name, text):
        path = self.folder / name
        path.write_text(text)
        return path

    def verdict(self, item):
        number, case = item
        source = self.path(f"v{number}.ax", module([item], "fn main() -> u64 { 0 }"))
        output = self.folder / f"v{number}.o"
        code, out = call(self.options.compiler, self.obj_mode, source, output)
        mine = "+" if code == 0 else "-"
        if (code == 0) != output.exists() or code not in (0, 2, 3):
            raise SystemExit(f"{case.name}: exit {code}\n{out}")
        rust = None
        if self.options.rust:
            code, text = call(self.options.rust, "check", source)
            rust = "+" if code == 0 else "-"
            if code and "✗" not in text:
                raise SystemExit(f"{case.name}: Rust says\n{text}\n{source.read_text()}")
            self.reasons[number] = (out.strip().split("\n")[0], " ".join(re.findall(r"✗ (.*)", text))[:160])
        output.unlink(missing_ok=True)
        return rust, mine

    def run(self, family, numbered):
        """The printed lines of the cases, which all belong to one family."""
        effects = "{ Console }"
        main = [c.calls(n) for n, c in numbered] + [f"fn main() -> u64 uses {effects} {{"]
        for number, case in numbered:
            for c, n in ARGUMENTS:
                main.append(f'    Console.print("{number}", run{number}({c}, {n}));')
        source = self.path(f"r{family}.ax", module(numbered, "\n".join(main + ["    0", "}"])))
        asm, binary = self.folder / f"r{family}.s", self.folder / f"r{family}"
        code, out = call(self.options.compiler, self.asm_mode, source, asm)
        if code:
            line = re.search(r"own:(\d+):", out)
            found = re.search(r"case(\d+)", source.read_text().split("\n")[int(line.group(1)) - 1]) if line else None
            name = dict(numbered)[int(found.group(1))].name if found else "the accepted cases together"
            raise SystemExit(f"{name}: {out.splitlines()[0]}")
        pfx = "_" if sys.platform == "darwin" else ""
        text = re.sub(
            rf"^([ \t]*(?:bl|call)[ \t]+{pfx})axiom_(vec_u8|vec|smap|map|strbuf)_(new|with_capacity|drop)$",
            r"\1trace_\2_\3",
            asm.read_text(),
            flags=re.M,
        )
        asm.write_text(text)
        link = ["-Wl,-dead_strip"] if sys.platform == "darwin" else ["-Wl,--gc-sections", "-pthread", "-lm"]
        code, out = call("cc", *self.objects, asm, "-o", binary, *link, timeout=300)
        if code:
            raise SystemExit(out)
        code, mine = call(binary, timeout=120)
        rust = None
        if self.options.rust:
            _, text = call(self.options.rust, "run", source, timeout=300)
            rust = [line for line in text.split("\n") if re.match(r"drop |\d+ \d", line)]
        return [line for line in mine.split("\n") if line and "Native" not in line], rust, code

    def build(self):
        self.obj_mode = "--obj-arm64" if sys.platform == "darwin" else "--obj-x86_64"
        self.asm_mode = "--asm-arm64" if sys.platform == "darwin" else "--asm-x86_64"
        self.objects = []
        flags = ["-O1", "-ffunction-sections", "-fdata-sections", "-c"]
        for unit in ("runtime/axiom_core.c", "runtime/ax_bytes_hw.c", self.path("trace.c", TRACE)):
            target = self.folder / (Path(unit).stem + ".o")
            code, out = call("cc", *flags, unit, "-o", target, timeout=300)
            if code:
                raise SystemExit(out)
            self.objects.append(target)


def digest(lines):
    return hashlib.sha256("\n".join(lines).encode()).hexdigest()[:4]


def read_table():
    """The words of the cases, by the name of the group."""
    groups = {}
    for line in TABLE.read_text().splitlines():
        name, words = line.split("\t")
        groups[name] = words.split(" ")
    return groups


def group(case):
    return " ".join(case.name.split(" ")[:2])


def split(lines, numbers):
    """The lines of each case. What a destructor prints comes before the result."""
    parts, waiting = {n: [] for n in numbers}, []
    for line in lines:
        waiting.append(re.sub(r"^\d+ ", "= ", line))
        found = re.match(r"(\d+) ", line)
        if found:
            parts[int(found.group(1))] += waiting
            waiting = []
    return parts, waiting


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--rust", type=Path)
    parser.add_argument("--write", action="store_true")
    parser.add_argument("--show", help="print the program of each case whose name contains this")
    parser.add_argument("--strict", action="store_true", help="list what only the bootstrap compiler refuses")
    parser.add_argument("--all", action="store_true")
    options = parser.parse_args()
    everything = list(enumerate(cases(options.all)))
    if options.show:
        for number, case in everything:
            if options.show in case.name:
                print(f"// {case.name}\n{case.function(number)}")
        return 0
    groups, table = {}, {}
    for number, case in everything:
        groups.setdefault(group(case), []).append(number)
    compared = not options.write and not options.all
    if compared:
        known = read_table()
        if {k: len(v) for k, v in known.items()} != {k: len(v) for k, v in groups.items()}:
            raise SystemExit("ownership.txt has other cases")
        table = {n: w for k, numbers in groups.items() for n, w in zip(numbers, known[k])}
    problems, words = [], {}
    with tempfile.TemporaryDirectory(prefix="axiom-own-") as folder:
        runner = Runner(options, folder)
        runner.reasons = {}
        runner.build()
        # A family that either compiler refuses as a whole would hide all of its cases.
        for index, (family, _, _, _) in enumerate(ORIGINS.values()):
            source = runner.path(f"f{index}.ax", f"module own\n{COMMON}{family[0]}\nfn main() -> u64 {{ 0 }}")
            for command in [(options.compiler, "--verify-only")] + ([(options.rust, "check")] if options.rust else []):
                code, out = call(*command, source)
                if code:
                    raise SystemExit(out)
        # The accepted cases of the table are compiled together below.
        single = [x for x in everything if options.rust or table[x[0]] in "-."]
        with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
            verdicts = dict(zip([n for n, _ in single], pool.map(runner.verdict, single)))
            accepted = {}
            for number, case in everything:
                old = table.get(number)
                rust, mine = verdicts.get(number, ("+", "+"))
                if rust is None:
                    rust = "-" if old == "-" else "+"
                if rust == "-" and mine == "+":
                    problems.append(f"accepted, but Rust refuses it: {case.name}: {runner.reasons.get(number, '')}")
                if options.strict and rust == "+" and mine == "-":
                    print(f"strict: {case.name}: {runner.reasons.get(number, ('',))[0]}")
                words[number] = "-" if rust == "-" else "." if mine == "-" else "+"
                if old is not None and words[number] != (old if old in "-." else "+"):
                    problems.append(f"{case.name}: {words[number]}, but the table has {old}")
                if (rust, mine) == ("+", "+"):
                    accepted.setdefault(list(ORIGINS).index(case.origin), []).append((number, case))
            runs = list(pool.map(lambda x: (x[1], *runner.run(*x)), accepted.items()))
        for numbered, mine, rust, code in runs:
            own, rest = split(mine, [n for n, _ in numbered])
            if code or rest:
                problems.append(f"{numbered[0][1].origin}: exit {code}, {rest}, after {mine[-3:]}")
            reference = split(rust, [n for n, _ in numbered])[0] if rust is not None else None
            for number, case in numbered:
                words[number] = digest(own[number])
                if len([x for x in own[number] if x[0] == "="]) != len(ARGUMENTS):
                    problems.append(f"{case.name}: incomplete output")
                if reference is not None and reference[number] != own[number]:
                    problems.append(f"{case.name}: prints {own[number]}, Rust {reference[number]}")
                if compared and words[number] != table[number]:
                    problems.append(f"{case.name}: prints {own[number]}, which is not in the table")
    for problem in problems:
        print(problem)
    refused, strict = (sum(w == c for w in words.values()) for c in "-.")
    print(
        f"{len(words)} cases: {len(words) - refused - strict} accepted and run, {refused} refused by both, "
        f"{strict} refused by the bootstrap compiler only, {len(problems)} problems"
    )
    if options.write and not problems:
        TABLE.write_text("".join(f"{k}\t{' '.join(words[n] for n in v)}\n" for k, v in groups.items()))
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
