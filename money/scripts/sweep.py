#!/usr/bin/env python3
"""Compares cascabel_money with Python's `decimal` module over a randomized sweep.

    python3 -I money/scripts/sweep.py MONEY_CHECK N SEED [SUMMARY.json]

Runs `MONEY_CHECK --sweep N SEED` (one line per case: the operation, its operands and the
result Rattle computed, or the error code) and recomputes every case with `decimal` at 400
digits of precision, rounding with ROUND_HALF_EVEN / ROUND_HALF_UP / ROUND_DOWN / ROUND_UP.
Allocation is checked against the cumulative-floor definition with integers, and against
conservation. Prints a count per operation and every mismatch (up to 20); exits 1 on any.
"""
import decimal
import json
import re
import subprocess
import sys
from decimal import Decimal as D

MAX = 10**18 - 1
MODES = {
    "half_even": decimal.ROUND_HALF_EVEN,
    "half_up": decimal.ROUND_HALF_UP,
    "down": decimal.ROUND_DOWN,
    "up": decimal.ROUND_UP,
}
CTX = decimal.Context(prec=400, Emax=999999, Emin=-999999, traps=[decimal.InvalidOperation, decimal.DivisionByZero])
GRAMMAR = re.compile(r"-?[0-9]+(\.[0-9]+)?")


def scale_of(text):
    return len(text.split(".")[1]) if "." in text else 0


def show(x, scale):
    """x at `scale` as canonical text, or money.overflow past 18 digits."""
    q = x.quantize(D(1).scaleb(-scale), context=CTX)
    coefficient = int(q.scaleb(scale, context=CTX))
    if abs(coefficient) > MAX:
        return "money.overflow"
    text = format(q, "f")
    if coefficient == 0:
        text = text.lstrip("-")
    return text


def rounded(x, scale, mode):
    q = x.quantize(D(1).scaleb(-scale), rounding=MODES[mode], context=CTX)
    return show(q, scale)


def parse(text):
    """The same grammar and the same order of limit checks as Decimal::parse."""
    if not GRAMMAR.fullmatch(text):
        return "money.syntax"
    mag, scale, dot = 0, 0, False
    for ch in text:
        if ch == ".":
            dot = True
        elif ch.isdigit():
            if mag >= 10**17:
                return "money.overflow"
            mag = mag * 10 + int(ch)
            if dot:
                scale += 1
                if scale > 18:
                    return "money.scale_too_large"
    return show(D(text), scale)


def allocate(total_text, ratios):
    if sum(ratios) == 0:
        return "money.no_ratios"
    minor = int(D(total_text).scaleb(2))
    sign, mag, whole = (-1 if minor < 0 else 1), abs(minor), sum(ratios)
    parts, so_far, given = [], 0, 0
    for r in ratios:
        so_far += r
        upto = mag * so_far // whole
        parts.append(sign * (upto - given))
        given = upto
    assert sum(parts) == minor
    return ",".join(show(D(p).scaleb(-2), 2) for p in parts)


def expected(op, args):
    if op in ("add", "sub"):
        a, b = D(args[0]), D(args[1])
        s = max(scale_of(args[0]), scale_of(args[1]))
        x = CTX.add(a, b) if op == "add" else CTX.subtract(a, b)
        return show(x, s)
    if op == "rescale":
        return rounded(D(args[0]), int(args[1]), args[2])
    if op == "mul":
        return rounded(CTX.multiply(D(args[0]), D(args[1])), int(args[2]), args[3])
    if op == "div":
        if D(args[1]) == 0:
            return "money.divide_by_zero"
        return rounded(CTX.divide(D(args[0]), D(args[1])), int(args[2]), args[3])
    if op == "cmp":
        a, b = D(args[0]), D(args[1])
        return "%s %s" % (str(a < b).lower(), str(a == b).lower())
    if op == "parse":
        return parse(args[0])
    if op == "alloc":
        return allocate(args[0], [int(r) for r in args[1].split(",")])
    if op == "tax":
        net, pct, mode = D(args[0]), D(args[1]), args[2]
        tax = rounded(CTX.divide(CTX.multiply(net, pct), D(100)), 2, mode)
        if tax.startswith("money."):
            return tax
        gross = show(CTX.add(net, D(tax)), 2)
        return gross if gross.startswith("money.") else "%s,%s" % (tax, gross)
    raise ValueError(op)


ARITY = {"add": 2, "sub": 2, "rescale": 3, "mul": 4, "div": 4, "cmp": 2, "parse": 1, "alloc": 2, "tax": 3}


def main():
    binary, n, seed = sys.argv[1], sys.argv[2], sys.argv[3]
    out = subprocess.run([binary, "--sweep", n, seed], check=True, capture_output=True, text=True).stdout
    counts, bad = {}, []
    for line in out.splitlines():
        words = line.split(" ")
        op = words[0]
        k = ARITY[op]
        args, got = words[1 : 1 + k], " ".join(words[1 + k :])
        want = expected(op, args)
        counts[op] = counts.get(op, 0) + 1
        if got != want:
            bad.append("%s %s: rattle %s, python %s" % (op, " ".join(args), got, want))
    total = sum(counts.values())
    print("sweep: %d cases (%s), %d mismatches" % (total, ", ".join("%s %d" % kv for kv in sorted(counts.items())), len(bad)))
    for b in bad[:20]:
        print("MISMATCH " + b)
    if len(sys.argv) > 4:
        with open(sys.argv[4], "w") as f:
            json.dump({"cases": total, "mismatches": len(bad), "by_operation": counts, "seed": int(seed)}, f)
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
