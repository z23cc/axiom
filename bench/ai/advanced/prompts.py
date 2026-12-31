"""Export the advanced one-shot prompts without reading any grading data."""

import hashlib
import json
from pathlib import Path

PUBLIC = Path(__file__).with_name("public.json")


def export():
    prompts = {}
    for name, task in json.loads(PUBLIC.read_bytes()).items():
        lines = [
            "Complete solve in Axiom. Return only the function body, without outer",
            "braces, Markdown or explanation. Replace /* BODY */ in this module.",
            "Handle the entire stated input domain. Arithmetic is checked. U64.MAX is the largest u64.",
            task["prompt"],
            "pure module sample",
        ]
        if "setup" in task:
            lines.append(task["setup"])
        lines.append(task["signature"])
        if "requires" in task:
            lines.append("requires { " + task["requires"] + " }")
        lines.append("{ /* BODY */ }")
        prompts[name] = "\n".join(lines)
    raw = json.dumps(prompts, sort_keys=True, separators=(",", ":")).encode()
    return dict(prompts=prompts, prompts_sha256=hashlib.sha256(raw).hexdigest())


if __name__ == "__main__":
    print(json.dumps(export(), sort_keys=True, indent=2))
