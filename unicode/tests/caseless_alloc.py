"""Peak RSS of bounded caseless keys and matches against the documented allocation bounds.

Usage: python3 -I tests/caseless_alloc.py CASELESS_CHECK [N] [--identifier]

Runs `CASELESS_CHECK --alloc CASE KIND N` in fresh processes, with peak RSS taken as in
tests/alloc.py (whose peak_kib this script uses). The input is N copies of one scalar (default
N = 349,525, about 1 MiB): U+1F82 for Canonical (3 bytes, 4 scalars in the key, 8 bytes) and
U+FDFA for Default and Compatibility (3 bytes; 18 scalars and 33 bytes in the D146 key).

- floor KIND:  the input only (the reference peak);
- early KIND:  bounded_caseless_key with max_output_bytes one byte under the key's exact length.
               The key is measured by streaming before any scratch exists, so the documented
               bound is 0 above the floor. A library that built its stage vectors first would
               allocate 16 x (D1 + D2) bytes (Canonical, 128 x N) or more (Compatibility).
- differ KIND: bounded_caseless_match of the input with the input plus "a": the key lengths fit
               and the scalar counts differ, so the documented bound is 0.
- whole KIND:  the same call at exactly the key's length: it must succeed, and its peak must
               reach the last stage's scratch (16 x D bytes, D the key's scalar count) less the
               margin, which shows that this measurement can see the scratch the early case must
               not have; at most 32 x max_output_bytes of scratch plus the output itself.

With --identifier (CASELESS_CHECK built with the feature nfkc_casefold), the bounded identifier
(D147) forms on N copies of U+FDFA too: its key has D = 18 decomposed scalars per copy before
composition (33 bytes, nothing composes), and its NFD is the input (D1 = 1 per copy). The early
check refuses before any scratch exactly when ceil(D / 4) > max_output_bytes.

- early, first, second Identifier: the key, and a match whose first or second operand is the
  input (the other ""), at max_output_bytes = ceil(D / 4) - 1, the largest limit the early check
  must refuse: the documented bound is 0 above the floor. Without the early check (or with a
  looser one) the call builds the NFD scratch and the key's vector, 16 x (D1 + D) bytes, before
  refusing.
- late Identifier: the key at ceil(D / 4), which passes the early check and is refused only after
  composition: its peak must reach that scratch, 16 x (D1 + D) bytes, less the margin, which shows
  that this measurement can see what the early cases must not allocate; at most the documented
  16 x (6 x max_input_bytes + 4 x max_output_bytes).

Every bound has the 16 MiB margin of tests/alloc.py.
"""

import importlib.util
from pathlib import Path
import sys

sys.dont_write_bytecode = True
_spec = importlib.util.spec_from_file_location("alloc", Path(__file__).resolve().parent / "alloc.py")
alloc = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(alloc)

# Per kind: (UTF-8 bytes of one copy's key, scalars of one copy's key), counted from the
# definitions: U+1F82 -> U+03B1 U+0313 U+0300 U+03B9 (D145); U+FDFA under D144 is itself; under
# D146 its NFKD (18 scalars, 33 bytes, nothing in it folds).
KEY = {"Canonical": (8, 4), "Default": (3, 1), "Compatibility": (33, 18)}
# D147 key of one U+FDFA: (UTF-8 bytes, decomposed scalars before composition, scalars of its NFD).
IDENTIFIER = (33, 18, 1)
MARGIN_KIB = alloc.MARGIN_KIB
RUNS = 3


def measure(binary, kind, n, cases, limit):
    """Peak above the floor of each (case, upper, lower) against its bounds; the number outside them."""
    floor = max(alloc.peak_kib(binary, ["floor", kind, str(n)]) for _ in range(RUNS))
    failures = 0
    for case, upper, lower in cases:
        peak = max(alloc.peak_kib(binary, [case, kind, str(n)]) for _ in range(RUNS))
        above = peak - floor
        verdict = ("TOO HIGH" if above > upper / 1024 + MARGIN_KIB
                   else "TOO LOW" if lower and above < lower / 1024 - MARGIN_KIB else "ok")
        failures += verdict != "ok"
        least = f", at least {lower / 1024:.0f} KiB - margin" if lower else ""
        print(f"caseless_alloc: {case:6} {kind:13} key {limit} bytes: peak {peak} KiB, floor {floor} KiB, "
              f"above floor {above} KiB; bound {upper / 1024:.0f} KiB + margin {MARGIN_KIB} KiB{least} {verdict}")
    return failures


def identifier(binary, n):
    """The bounded identifier cases (see the module docstring)."""
    key_bytes, decomposed, nfd = IDENTIFIER
    d = n * decomposed
    least = -(-d // 4)
    scratch = 16 * (n * nfd + d)
    documented = 16 * (6 * 3 * n + 4 * least)
    cases = [("early", 0, 0), ("first", 0, 0), ("second", 0, 0), ("late", documented, scratch)]
    return measure(binary, "Identifier", n, cases, n * key_bytes)


def main():
    binary = sys.argv[1]
    numbers = [a for a in sys.argv[2:] if not a.startswith("--")]
    n = int(numbers[0]) if numbers else 349525
    with_identifier = "--identifier" in sys.argv[2:]
    failures = 0
    for kind, (key_bytes, key_scalars) in KEY.items():
        limit = n * key_bytes
        cases = [("early", 0, 0), ("differ", 0, 0)]
        if kind != "Default":
            cases.append(("whole", 33 * limit, 16 * n * key_scalars))
        else:
            cases.append(("whole", limit, 0))
        failures += measure(binary, kind, n, cases, limit)
    if with_identifier:
        failures += identifier(binary, n)
    if failures:
        raise SystemExit(f"caseless_alloc: {failures} case(s) peaked outside the documented bounds")
    print(f"caseless_alloc: input {3 * n} bytes; every early refusal and unequal-count match stayed within "
          f"{MARGIN_KIB} KiB of the floor, and every whole key reached its scratch")
    if with_identifier:
        print(f"caseless_alloc: identifier (D147): the key and both operands of the match refused by the early "
              f"check stayed within {MARGIN_KIB} KiB of the floor, and the key refused after it reached its scratch")


if __name__ == "__main__":
    main()
