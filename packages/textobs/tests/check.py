from decimal import Decimal
import json
import subprocess
import sys


def check(binary, stdout, records):
    result = subprocess.run([binary], capture_output=True, encoding="utf-8")
    if result.returncode or result.stdout.strip() != stdout:
        raise SystemExit(
            f"{binary} exited {result.returncode}, stdout={result.stdout!r}\n{result.stderr}"
        )
    actual = [json.loads(line, parse_float=Decimal) for line in result.stderr.splitlines()]
    if actual != records:
        raise SystemExit(f"{binary}: expected {records!r}, got {actual!r}")


if __name__ == "__main__":
    test, example = sys.argv[1:]
    check(test, "", [
        {"level": "info", "message": "numbers",
         "fields": {"id": 18446744073709551617, "amount": Decimal("1234567890.12345678")}},
        {
            "level": "warn",
            "message": '猫 "quoted"\n\\end',
            "fields": {"data": [True, None, "a\tb"]},
        },
        {"counters": {"requests": 2147483647}, "gauges": {"active": 3}},
        {"counters": {"requests": 2147483649}, "gauges": {"active": -4}},
    ])
    check(example, "[Axiom Native] true", [
        {"level": "info", "message": "猫🙂", "fields": {"ok": True}},
        {"counters": {"requests": 2}, "gauges": {"active": 1}},
    ])
