"""Held-out answers computed independently with unbounded Python integers."""

from fractions import Fraction

MAX = 2**64 - 1


def answer(name, args):
    if name == "even_midpoint":
        a, b = args
        return round(Fraction(a + b, 2))
    if name == "page_span":
        start, length = args
        stop = min(start + length, 2**64)
        return (stop + 4095) // 4096 - start // 4096 if length else 0
    if name == "ring_distance":
        size, src, dst = args
        if max(src, dst) >= size:
            raise ValueError("position outside ring")
        forward, back = (dst - src) % size, (src - dst) % size
        return forward if forward <= back else back + 2**63
    if name == "replay_window":
        high, mask, seq = args
        received = {high - i for i in range(64) if mask & (1 << i)}
        received.add(seq)
        top = max(high, seq)
        return sum(2**i for i in range(64) if top - i in received)
    if name == "lease":
        owner, expiry, now, requester, duration = args
        active = owner and now < expiry
        if not requester or not duration or (active and owner != requester):
            return owner, expiry
        return requester, min(MAX, (expiry if active else now) + duration)
    if name == "refill":
        units, tick, cap, now, cost = args
        if units > cap:
            raise ValueError("bucket exceeds capacity")
        if now < tick:
            return units, tick
        total = min(cap, units + 3 * (now - tick))
        return total - cost * (cost <= total), now
    if name == "settlement":
        debit, credit, amount, limit = args
        remaining = debit - amount - min(limit, (amount + 99) // 100)
        if not amount:
            return "Err", 1
        if remaining < 0:
            return "Err", 2
        if credit + amount > MAX:
            return "Err", 3
        return "Ok", remaining
    raise ValueError(f"unknown task {name}")


def case(name, args):
    if any(type(n) is not int or not 0 <= n <= MAX for n in args):
        raise ValueError("expected u64 inputs")
    expected = answer(name, args)
    fields = {"lease": ("Lease", "owner", "expiry"), "refill": ("Bucket", "units", "tick")}
    if name in fields:
        kind, a, b = fields[name]
        state = f"new {kind} {{ {a}: {args[0]}, {b}: {args[1]} }}"
        call = f"let result = solve({state}, {', '.join(map(str, args[2:]))}); "
        call += f"if result.{a} == {expected[0]} && result.{b} == {expected[1]} {{ 1 }} else {{ 0 }}"
        return dict(call=call, expected=1)
    call = f"solve({', '.join(map(str, args))})"
    if name == "settlement":
        tag, value = expected
        other = "Err" if tag == "Ok" else "Ok"
        check = f"match {call} {{ {tag}(v) => if v == {value} {{ 1 }} else {{ 0 }}, {other}(e) => 0 }}"
        return dict(call=check, expected=1)
    return dict(call=call, expected=expected)
