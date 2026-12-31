"""Replay deterministic nested-call edits against two session binaries."""

import argparse
import json
import random
import subprocess


def workload(seed, mixed=False, blocks=False):
    def function_body(expr, fallback="value + 1"):
        if not blocks:
            return f"{{ {expr} }}"
        return (
            f"{{ let value: u64 = {expr}; "
            f"if value > n {{ let higher: u64 = value; higher }} else {{ {fallback} }} }}"
        )

    prefix = "module app\n"
    if mixed:
        prefix += (
            "struct Price { cents: u64 }\n"
            "fn keep(x: u64) -> u64 ensures |r| { r == x } { x }\n"
            "fn identity<T>(x: T) -> T { x }\n"
            'test "keep" { assert_eq(keep(1), 1); }\n'
            "fn wrapped(n: u64) -> u64 { identity(keep(f0(n))) }\n"
        )
    rng = random.Random(seed)
    functions = [f"fn f0(n: u64) -> u64 {function_body('n + 1')}\n"]
    for i in range(1, 20):
        expr = f"f{rng.randrange(i)}(f{rng.randrange(i)}(n)) + {i}"
        functions.append(f"fn f{i}(n: u64) -> u64 {function_body(expr)}\n")

    def source():
        return prefix + "".join(functions)

    yield {"op": "open", "source": source()}, {"revision": 0}
    for revision in range(12):
        session = str(revision)
        yield {"op": "begin", "session": session}, {"base_revision": revision}
        writes = set()
        for attempt in range(4):
            index = rng.randrange(1, len(functions))
            callee = f"f{rng.randrange(index)}"
            wrong = rng.choice(["true", "n,n", "", "missing(n)", "!n", "n + false"])
            if mixed and index % 3 == 0:
                callee = "wrapped"
            expr = f"{callee}({callee}(n + {rng.randrange(100000)})) + 1"
            if blocks and attempt < 2:
                # Isolate a mismatched branch type and a name escaping its branch.
                invalid = function_body(expr, ("true", "higher")[attempt])
            else:
                invalid = function_body(f"{callee}({callee}({wrong})) + 1")
            for valid, body in [(False, invalid), (True, function_body(expr))]:
                if valid:
                    writes.add(f"f{index}")
                    functions[index] = f"fn f{index}(n: u64) -> u64 {body}\n"
                yield (
                    {
                        "op": "patch",
                        "session": session,
                        "kind": "replace_body",
                        "fn_name": f"f{index}",
                        "code": body,
                    },
                    {"ok": valid},
                )
                yield (
                    {"op": "impact", "session": session},
                    {"ok": True, "writes": sorted(writes)},
                )
                yield {"op": "read", "session": session}, {"source": source()}
        yield {"op": "preview", "session": session}, {"ok": True}
        yield {"op": "commit", "session": session}, {"revision": revision + 1}
    yield {"op": "head"}, {"revision": 12, "source": source()}


def replay(binary, steps, seed):
    run = subprocess.run(
        [binary, "sessions"],
        input="".join(json.dumps(req) + "\n" for req, _ in steps),
        text=True,
        stdout=subprocess.PIPE,
        timeout=120,
        check=True,
    )
    replies = [json.loads(line) for line in run.stdout.splitlines()]
    if len(replies) != len(steps):
        raise RuntimeError(
            f"{binary}, seed {seed}: expected {len(steps)} replies, got {len(replies)}"
        )
    for index, ((req, expected), reply) in enumerate(zip(steps, replies)):
        if any(reply.get(k) != v for k, v in expected.items()) or (
            req["op"] == "patch"
            and not expected["ok"]
            and reply["error"]["code"] != "rejected"
        ):
            raise RuntimeError(
                f"{binary}, seed {seed}, step {index}: {req} expected {expected}, got {reply}"
            )
    return replies


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before")
    parser.add_argument("after")
    parser.add_argument("--seeds", type=int, default=10)
    parser.add_argument(
        "--mixed", action="store_true", help="exercise generic and contracted calls"
    )
    parser.add_argument(
        "--blocks",
        action="store_true",
        help="exercise immutable bindings and if/else scopes",
    )
    args = parser.parse_args()
    if args.seeds < 1:
        parser.error("seeds must be positive")
    count = 0
    for seed in range(args.seeds):
        steps = list(workload(seed, args.mixed, args.blocks))
        before = replay(args.before, steps, seed)
        after = replay(args.after, steps, seed)
        for i, (left, right) in enumerate(zip(before, after)):
            if left != right:
                raise RuntimeError(
                    f"seed {seed}, step {i}: {steps[i][0]}: {left} != {right}"
                )
        count += len(steps)
    result = {"seeds": args.seeds, "matching_replies": count}
    if args.mixed:
        result["mixed"] = True
    if args.blocks:
        result["blocks"] = True
    print(json.dumps(result))
