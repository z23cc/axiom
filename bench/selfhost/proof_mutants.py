#!/usr/bin/env python3
"""Check that proof_fuzz.py and ownership_fuzz.py find known errors in the bootstrap compiler.

Each mutant is a copy of the compiler with one error that makes a false proof, wrong code or a
wrong release possible. The fuzzer of its group has to find something in every one of them. A mutant that survives
shows a blind spot of that fuzzer, so that no finding for the real compiler is no evidence there.

    python3 bench/selfhost/proof_mutants.py target/debug/axiom target/bootstrap/axiomc

The compiler without an error then runs the same cases and must have no finding.

Exit code 1 means that a mutant survived. Exit code 2 means that a mutant could not be made: its
snippet is not in the function exactly once or the result does not compile. Then adapt MUTANTS.
It also means that no program of a mutant ran, or that the compiler without an error has a finding.
"""

import argparse
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PROVER, CHECKER, LLVM = "boot_prover.ax", "boot_checker.ax", "boot_llvm.ax"



def stale(version, test):
    """The places with this property have their present value and not the one of this version."""
    return (
        PROVER, "smt_rebind", "smt_slot(version, cur);",
        f"if version.byte_at_or(0, 0) == {ord(version)} && AstNodes[ListItems[cur].node_id].{test} "
        "{ smt_place(ListItems[cur].node_id); } else { smt_slot(version, cur); }",
    )


# name: (file, function, snippet of it, replacement)
OWNERSHIP = {
    "use-after-move": (CHECKER, "take_variable", "SymTab[sy].open = 0;",
        "if is_state_type(SymTab[sy].ty) { SymTab[sy].open = 0; }"),
    "move-on-one-path": (CHECKER, "merge_paths", "if SymTab[sy].open < other {", "if SymTab[sy].open > other {"),
    "move-in-loop": (CHECKER, "enter_loop", "if SymTab[sy].open > 4 {", "if SymTab[sy].open > 5 {"),
    "change-while-held": (CHECKER, "use_variable", "if strength > SymTab[sy].open {", "if strength > SymTab[sy].open + 4 {"),
    "move-of-borrowed": (CHECKER, "check_transfer", "< Fns[State[0].fn_id].param_count &&", "< 0 &&"),
    "no-release": (LLVM, "emit_cleanup", "if entry == 2 {", "if entry == 9 {"),
    "no-release-at-break": (LLVM, "emit_cleanup", "if entry == 2 {", "if entry == 2 && jump != 160 {"),
    "no-release-at-continue": (LLVM, "emit_cleanup", "if entry == 2 {", "if entry == 2 && jump != 161 {"),
    "no-bytes-release": (LLVM, "emit_vector_drop", "axiom_vec_u8_drop(ptr ", "axiom_vec_drop(ptr "),
    "no-destructor": (LLVM, "emit_cleanup", "if entry == 3 {", "if entry == 9 {"),
}
PROOFS = {
    # Arithmetic, definedness and control flow
    "sum-too-large": (PROVER, "smt_in_range", '" 18446744073709551615)"', '" 18446744073709551616)"'),
    "signed-too-large": (PROVER, "smt_in_range", '" 9223372036854775807)"', '" 9223372036854775809)"'),
    "signed-quotient": (PROVER, "smt_signed_division", "(- (div (- x) y))", "(div x y)"),
    "signed-remainder": (PROVER, "smt_signed_division", "(- (mod (- x) y))", "(mod x y)"),
    "zero-divisor": (PROVER, "vc_open", "if op >= 43 {", "if op == 43 {"),
    "quotient-of-minimum": (PROVER, "vc_open", "(op == 43 && ", "(op == 99 && "),
    "remainder-of-minimum": (PROVER, "vc_open", "if op == 44 && ", "if op == 99 && "),
    "short-circuit": (PROVER, "vc_open", "op == 70, guard", "op == 71, guard"),
    "question-mark": (PROVER, "vc_open", "smt_ensures(fi);", 'Out.str("true");'),
    "index-at-length": (PROVER, "vc_open", '        Out.str("(< ");\n        smt_term(index);', '        Out.str("(<= ");\n        smt_term(index);'),
    "read-of-missing-key": (PROVER, "vc_open", "        smt_has(nid);", '        Out.str("true");'),
    "pop-keeps-length": (PROVER, "smt_new_value", 'Out.str(" 0) 0 (- ");', 'Out.str(" 0) 0 (+ 0 ");'),
    # Calls
    "requires-of-call": (PROVER, "smt_contract", "smt_conditions(Fns[fi].req_head);", 'Out.str("true");'),
    "taken-argument": (PROVER, "smt_contract", 'smt_slot(" m", value);', 'Out.str(" "); smt_term(value);'),
    # Entry values
    "old-vector": stale("o", "kind == 2"),
    "old-column": stale("o", "kind == 8"),
    # Loops
    "invariant-at-entry": (PROVER, "vc_loop", "    smt_invariants(nid);", '    if probed() == 0 { Out.str("true"); } else { smt_invariants(nid); }'),
    "invariant-at-end": (PROVER, "vc_loop_end", "{\n        smt_invariants(nid);", '{\n        if probed() == 0 { Out.str("true"); } else { smt_invariants(nid); }'),
    "loop-keeps-variable": (PROVER, "written_place", "if k == 11 {", "if k == 9999 {"),
    "loop-keeps-set": (PROVER, "written_place", "if k == 253 || k == 254 {", "if k == 254 {"),
    "loop-keeps-push": (PROVER, "written_place", "if k == 253 || k == 254 {", "if k == 253 {"),
    "loop-keeps-column": stale("h", "kind == 8"),
    # Vectors, their elements and counts
    "push-length": (PROVER, "smt_new_value", '" 1)"', '" 0)"'),
    "new-vector-length": (PROVER, "smt_term", '"(mkvec 0 blank)"', '"(mkvec 1 blank)"'),
    "contradictory-elements": (PROVER, "smt_vec_sort", "(vdata v) i) 18446744073709551615)", "(vdata v) i) 9)"),
    "count-range": (PROVER, "smt_count_functions", "(<= 0 x len) x 0)", "(< 0 x len) x 0)"),
    "count-after-set": (PROVER, "vc_counts", 'Out.str(" (-");', 'Out.str(" (* 0");'),
    "count-comparison": (PROVER, "same_predicate", "if AstNodes[p].a != AstNodes[q].a", "if k == 1 && AstNodes[p].a != AstNodes[q].a"),
    "count-operand": (PROVER, "smt_operands", 'smt_slot(" s", AstNodes[p].e);', 'Out.str(" 0");'),
    "count-operand-order": (PROVER, "same_predicate", "return of_element == (AstNodes[q].e == AstNodes[y].e)", "return true"),
    # Code
    "signed-range": (LLVM, "emit_for", "icmp slt i64", "icmp ult i64"),
    "range-end": (LLVM, "emit_for", "icmp ult i64", "icmp ule i64"),
}
MUTANTS = {**PROOFS, **OWNERSHIP}


def replace_in_function(source, function, snippet, replacement):
    """The changed source, or the reason why there is none."""
    start = re.search(rf"^(pub )?fn {function}\b", source, re.M)
    if not start:
        return None, f"no function {function}"
    end = source.find("\n}\n", start.start())
    body = source[start.start() : end]
    if body.count(snippet) != 1:
        return None, f"{function} has {body.count(snippet)} times: {snippet!r}"
    return source[: start.start()] + body.replace(snippet, replacement) + source[end:], None


def build(compiler, folder, objects, mutant):
    file, function, snippet, replacement = mutant
    # The imports of the compiler are relative to its sources.
    for part in ("bootstrap", "src/stdlib"):
        shutil.copytree(ROOT / part, folder / part)
    path = folder / "bootstrap" / file
    source, problem = replace_in_function(path.read_text(), function, snippet, replacement)
    if problem:
        return problem
    path.write_text(source)
    made = subprocess.run(
        [compiler, "--llvm", "bootstrap/axiomc_self.ax", "mutant.ll"],
        cwd=folder, capture_output=True, text=True,
    )
    if made.returncode != 0:
        return "does not compile: " + made.stdout.strip()[-300:]
    flags = ["-Wl,-dead_strip"] if sys.platform == "darwin" else ["-Wl,--gc-sections", "-pthread", "-lm"]
    linked = subprocess.run(
        ["clang", "-O1", "-w", "-Wno-override-module", *objects, "mutant.ll", "-o", "axiomc", *flags],
        cwd=folder, capture_output=True, text=True,
    )
    return "does not link: " + linked.stderr[-300:] if linked.returncode != 0 else None


def fuzz(script, axiom, compiler, seed, keep, *limit):
    """The output of the fuzzer, or None if it failed."""
    done = subprocess.run(
        [
            sys.executable, str(ROOT / f"bench/selfhost/{script}"), axiom, str(compiler),
            "--seed", str(seed), "--first", "--keep", str(keep), *limit,
        ],
        capture_output=True, text=True,
    )
    lines = done.stdout.strip().split("\n")
    if done.returncode not in (0, 1) or not re.search(r"\d+ cases, \d+ findings", lines[-1]):
        print(done.stderr.strip()[-600:], file=sys.stderr)
        return None
    return lines


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("axiom", type=Path)
    parser.add_argument("stage1", type=Path)
    parser.add_argument("names", nargs="*", help="only these mutants")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--seconds", type=int, default=120, help="limit for one mutant")
    parser.add_argument("--build-only", action="store_true", help="only check that each one can be made")
    options = parser.parse_args()
    axiom, stage1 = str(options.axiom.resolve()), str(options.stage1.resolve())
    unknown = set(options.names) - set(MUTANTS)
    if unknown:
        parser.error(f"no mutant {', '.join(sorted(unknown))}, there are {', '.join(MUTANTS)}")

    survived, broken = [], []
    with tempfile.TemporaryDirectory(prefix="axiom-mutants-") as work:
        objects = []
        for unit in ("axiom_core", "ax_bytes_hw"):
            objects.append(f"{work}/{unit}.o")
            subprocess.run(
                ["clang", "-O1", "-ffunction-sections", "-fdata-sections", "-c", f"runtime/{unit}.c", "-o", objects[-1]],
                cwd=ROOT, check=True,
            )
        names, last = options.names or list(MUTANTS), {}
        for name in names:
            folder = Path(work) / name
            problem = build(stage1, folder, objects, MUTANTS[name])
            if problem:
                broken.append(name)
                print(f"BROKEN    {name}: {problem}", flush=True)
                continue
            if options.build_only:
                print(f"built     {name}", flush=True)
                continue
            script = "ownership_fuzz.py" if name in OWNERSHIP else "proof_fuzz.py"
            lines = fuzz(script, axiom, folder / "axiomc", options.seed, folder / "findings", "--seconds", str(options.seconds))
            found = re.match(r"([a-z-]+): case (\d+)", lines[0]) if lines else None
            if lines is None:
                broken.append(name)
                print(f"BROKEN    {name}: the fuzzer failed", flush=True)
            elif found is None and not any(re.search(r"\d (programs|accepted by both)$", line) for line in lines):
                # Such a mutant hides its error, for example with a refusal of the common declarations.
                broken.append(name)
                print(f"BROKEN    {name}: no program ran", flush=True)
            elif found is None:
                survived.append(name)
                print(f"SURVIVED  {name}: {lines[-1]}", flush=True)
            else:
                last[script] = max(last.get(script, 0), int(found.group(2)) + 1)
                print(f"found     {name}: {found.group(1)} in case {found.group(2)}", flush=True)
            shutil.rmtree(folder)
        for script, count in last.items():
            lines = fuzz(script, axiom, stage1, options.seed, Path(work) / "control", "--count", str(count))
            if lines is None or not lines[-1].startswith(f"{count} cases, 0 findings"):
                broken.append(script)
                print(f"BROKEN    {script} with the compiler without an error: {lines[0] if lines else 'it failed'}")
    print(f"{len(names)} mutants, {len(survived)} survived, {len(broken)} could not be tested")
    return 2 if broken else 1 if survived else 0


if __name__ == "__main__":
    sys.exit(main())
