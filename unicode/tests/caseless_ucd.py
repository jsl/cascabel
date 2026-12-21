"""Independent reference test of caseless matching (D144 to D147) and of NFD and NFKD.

Usage: python3 -I tests/caseless_ucd.py CASELESS_CHECK UCD_DIR [--identifier]

UCD_DIR holds the pinned Unicode 15.0.0 files UnicodeData.txt, CaseFolding.txt,
DerivedNormalizationProps.txt and NormalizationTest.txt. The reference is
tests/caseless_reference.py: written from the definitions of chapter 3 (sections 3.11 to 3.13)
and UAX #15, it parses those files itself, never imports unicodedata and shares no code with
any generator. It is first checked on every line of NormalizationTest.txt (NFC, NFD, NFKC and
NFKD conformance invariants, and invariance of every scalar not in Part 1).

With --identifier, CASELESS_CHECK must be built with the feature nfkc_casefold (tables from
generate_nfkc_casefold.py) and D147 is checked too; without it, D144 to D146 only.

1. Every scalar, every column of every NormalizationTest.txt line, the hard cases and a seeded
   pseudo-random sample: nfd, nfkd and every key must equal the reference. For the
   NormalizationTest.txt strings, nfd must also equal column 3 (columns 1 to 3) or column 5
   (columns 4 and 5), and nfkd column 5. caseless_check also checks every bounded key and match
   of each of these strings at exact limits and one byte under them.
2. Pairs from the sample (many built to match: case variants, NFD and NFKD forms, foldings):
   every predicate must equal the equality of the reference keys. On the predicates' own
   results: each match is reflexive and symmetric on every tested pair and transitive on every
   chosen triple (all three pairs are tested), and D145 implies D146 (it follows from the
   definitions: NFKD(toCasefold(NFD(X))) is NFKD of the D145 key, so the D146 key is a function
   of the D145 key). Whether D144 implies D145, and whether D146 implies D147, is counted and
   reported, not assumed. Neither holds (see USAGE.md): the two known D144-without-D145 pairs, and
   with --identifier the known D146-without-D147 pair, must be found.
"""

import importlib.util
import io
from pathlib import Path
import random
import subprocess
import sys

sys.dont_write_bytecode = True
_spec = importlib.util.spec_from_file_location("caseless_reference", Path(__file__).resolve().parent / "caseless_reference.py")
reference_module = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(reference_module)

SEED = 20261220
MAX_SCALARS_PER_INPUT_BYTE = 6  # src/lib.rs states the same constant
SAMPLE = 12000
NAMES = ["D144", "D145", "D146", "D147"]
EXPECTED = {"NormalizationTest lines": 19074, "invariant scalars": 1095035}
# Hard cases named by the task: sharp s, capital sharp s, final sigma, U+0345, Turkic i
# characters, ligatures, Cherokee, Deseret, Adlam, reordering after folding, Hangul, fullwidth
# and other compatibility forms, default ignorables.
KNOWN_D144_NOT_D145 = [("\u0345\u0313", "\u03b9\u0313"), ("a\u0345\u0301", "a\u03b9\u0301")]
# U+037A is U+0020 U+0345 under NFKD and U+0020 U+03B9 under NFKC_Casefold, so U+1ACB (class 230)
# sorts before the iota in the D146 keys and after it in the D147 key of the first string.
KNOWN_D146_NOT_D147 = [("\u037a\u1acb", "\u0020\u1acb\u0345")]
HARD = ["\u00df", "\u1e9e", "SS", "ss", "Stra\u00dfe", "STRASSE", "\u03a3\u0391\u03a3", "\u03c3\u03b1\u03c2",
        "\u03c2", "\u1fb3", "\u1fbc", "\u0345", "\u03b9", "\u0399", "\u1fc3", "a\u0345\u0301", "a\u03b9\u0301",
        "\u0345\u0313", "\u03b9\u0313", "\u03a9\u1fd6", "\u1ffc\u0342", "\u03ab\u0301", "\u03b0", "S\u015a",
        "\u1e9e\u0301", "I", "i", "\u0130", "\u0131", "i\u0307", "I\u0307", "\ufb00", "\ufb01", "\ufb03", "\ufb05",
        "\ufb06", "FFI", "\u01c4", "\u01c5", "\u01c6", "\u13a0", "\uab70", "\u13f0", "\u13f8", "\U00010400",
        "\U00010428", "\U0001e900", "\U0001e922", "\uac01", "\u1100\u1161\u11a8", "\uac00\u11a8", "\uff21",
        "\uff41", "\u3392", "MHz", "\u2460", "\u00bd", "1\u20442", "\u00c5", "\u212b", "A\u030a", "\u01f0",
        "J\u030c", "\u0390", "\u1e9b\u0323", "a\u00adb", "a\u200bb", "\u212a", "\u017f", "\u1ff7", "\ufdfa",
        "\u0587", "\u1f82", "\u1f8a", "\u2126", "\U0001d400", "\u33c7", "",
        # D146's first folding: U+0345 in U+1F80 becomes the starter U+03B9 before NFKD makes U+FF9E
        # the class-8 U+3099, so U+3099 stays after the iota (without that folding it would not).
        "\u1f80\uff9e", "\u03b1\u0313\u03b9\u3099", "\u1f80\u3099", "\u1f80\uff9f",
        # D146 without D147 (KNOWN_D146_NOT_D147).
        "\u037a\u1acb", "\u0020\u1acb\u0345", "\u0020\u03b9\u1acb"]


def show(pair):
    return " vs ".join("<" + " ".join(f"U+{ord(c):04X}" for c in text) + ">" for text in pair)


def run(binary, mode, texts, timeout=1800):
    result = subprocess.run([binary, mode], input="\0".join(texts).encode(), stdout=subprocess.PIPE,
                            check=True, timeout=timeout)
    return io.BytesIO(result.stdout)


def take(stream):
    size = int.from_bytes(stream.read(4), "big")
    return stream.read(size).decode()


def alphabet(ref):
    """Characters likely to interact under folding and normalization, from the official data."""
    chars = set("aAbBiIjJkKsSzZ\u00df")
    for cp in range(0x110000):
        if 0xD800 <= cp <= 0xDFFF:
            continue
        ch = chr(cp)
        folded = ref.to_casefold(ch)
        if folded != ch and (len(folded) > 1 or ref.nfd(ch) != ch or ref.nfkd(folded) != folded):
            chars.add(ch)
        elif cp in ref.ccc and cp < 0x370:
            chars.add(ch)
        # Compatibility decompositions that bring in a combining mark (U+FF9E, U+037A, U+00A8, ...):
        # the mark appears only at an NFKD stage, after a folding may have made a starter.
        nfkd = ref.nfkd(ch)
        if nfkd != ref.nfd(ch) and any(ord(c) in ref.ccc for c in nfkd):
            chars.add(ch)
    chars.update("\u0345\u1fb3\u1fc3\u1ff3\u1f80\u1f88\u00c5\u212b\u2126\u212a\u0130\u0131\uac00\uac01\u1100"
                 "\u1161\u11a8\uff21\uff41\u3392\u2460\u00bd\u00ad\u200b\u034f\ufb01\ufb03\U00010400\U0001e900"
                 "\u13a0\uab70\u13f8\u0323\u0342\u0313\u0314")
    return sorted(chars)


def variants(ref, rng, text, inverse):
    """Strings that some of the relations equate with `text`."""
    out = [ref.nfd(text), ref.nfkd(text), ref.to_casefold(text), ref.nfc(text)]
    swapped = "".join(rng.choice(inverse.get(c, [c])) for c in text)
    out.append(swapped)
    out.append(ref.nfd(swapped))
    return out


def sample(ref):
    rng = random.Random(SEED)
    chars = alphabet(ref)
    inverse = {}
    for ch, folded in ref.folding.items():
        if len(folded) == 1:
            inverse.setdefault(folded, [folded]).append(ch)
    bases = ["".join(rng.choice(chars) for _ in range(rng.randint(0, 4))) for _ in range(SAMPLE)]
    texts = list(bases)
    for base in bases[:SAMPLE // 2]:
        texts.extend(variants(ref, rng, base, inverse))
    seen, unique = set(), []
    for text in texts:
        if text not in seen:
            seen.add(text)
            unique.append(text)
    return unique, rng


def check_strings(binary, ref, identifier, directory, texts, rows):
    stream = run(binary, "--stream", texts)
    outputs = 6 if identifier else 5
    count = 0
    most = [(0, 0)] * 4  # (scalars per input byte, code point) of each key, D147 before composition
    for cp in range(0x110000):
        if 0xD800 <= cp <= 0xDFFF:
            continue
        got = compare(stream, ref, chr(cp), outputs, f"U+{cp:04X}")
        mapped = ref.nfd("".join(ref.nfkc_cf.get(c, c) for c in ref.nfd(chr(cp))))
        for k, n in enumerate([len(got[2]), len(got[3]), len(got[4]), len(mapped)]):
            ratio = n / len(chr(cp).encode())
            if ratio > most[k][0]:
                most[k] = (ratio, cp)
        count += 1
    # Every stage's scalar count is a sum over the input's scalars, so the largest ratio of a
    # single scalar bounds every string; the documented scratch bounds rely on it.
    for k, (ratio, cp) in enumerate(most):
        if ratio > MAX_SCALARS_PER_INPUT_BYTE:
            raise SystemExit(f"caseless_ucd: the {NAMES[k]} key of U+{cp:04X} has {ratio} scalars per input byte")
    print("caseless_ucd: most key scalars per input byte over all scalars (D147 before composition): "
          + ", ".join(f"{NAMES[k]} {ratio:g} (U+{cp:04X})" for k, (ratio, cp) in enumerate(most))
          + f"; none above MAX_SCALARS_PER_INPUT_BYTE = {MAX_SCALARS_PER_INPUT_BYTE}")
    nt = 0
    for index, text in enumerate(texts):
        got = compare(stream, ref, text, outputs, f"string {index} {text!r}")
        if index < len(rows) * 5:
            row = rows[index // 5]
            column = index % 5
            if got[0] != (row[2] if column < 3 else row[4]) or got[1] != row[4]:
                raise SystemExit(f"caseless_ucd: NFD/NFKD differ from NormalizationTest column 3/5 at row "
                                 f"{index // 5 + 1}, column {column + 1}")
            nt += 1
    if stream.read(1):
        raise SystemExit("caseless_ucd: unexpected trailing bytes")
    return count, nt


def compare(stream, ref, text, outputs, where):
    got = [take(stream) for _ in range(outputs)]
    want = [ref.nfd(text), ref.nfkd(text), *ref.keys(text)][:outputs]
    for name, g, w in zip(["nfd", "nfkd", *NAMES], got, want):
        if g != w:
            raise SystemExit(f"caseless_ucd: {name} of {where} is {g!r}, the reference gives {w!r}")
    return got


def check_pairs(binary, ref, identifier, texts, rng):
    kinds = 4 if identifier else 3
    keys = {t: ref.keys(t) for t in texts}
    groups = [{} for _ in range(kinds)]
    for t in texts:
        for k in range(kinds):
            groups[k].setdefault(keys[t][k], []).append(t)
    pairs = set()
    triples = []
    for k in range(kinds):
        for members in groups[k].values():
            if len(members) < 2:
                continue
            chosen = members[:8]
            for a in chosen:
                for b in chosen:
                    pairs.add((a, b))
            for _ in range(4):
                triples.append(tuple(rng.choice(chosen) for _ in range(3)))
    for _ in range(len(texts) * 4):
        a, b, c = rng.choice(texts), rng.choice(texts), rng.choice(texts)
        triples.append((a, b, c))
    for a, b, c in triples:
        pairs.update([(a, b), (b, c), (a, c), (b, a)])
    for t in texts:
        pairs.add((t, t))
    pairs.update(KNOWN_D144_NOT_D145)
    if identifier:
        pairs.update(KNOWN_D146_NOT_D147)
    ordered = sorted(pairs)
    stream = run(binary, "--pairs", [s for pair in ordered for s in pair])
    bits = dict(zip(ordered, stream.read()))
    if len(bits) != len(ordered) or stream.read(1):
        raise SystemExit("caseless_ucd: wrong number of pair results")
    for (a, b), value in bits.items():
        for k in range(kinds):
            if bool(value >> k & 1) != (keys[a][k] == keys[b][k]):
                raise SystemExit(f"caseless_ucd: {NAMES[k]} match of {a!r} and {b!r} disagrees with the reference keys")
    held = [0] * kinds
    for k in range(kinds):
        for t in texts:
            if not bits[(t, t)] >> k & 1:
                raise SystemExit(f"caseless_ucd: {NAMES[k]} is not reflexive at {t!r}")
        for (a, b), value in bits.items():
            if (b, a) in bits and (value >> k & 1) != (bits[(b, a)] >> k & 1):
                raise SystemExit(f"caseless_ucd: {NAMES[k]} is not symmetric at {a!r}, {b!r}")
        for a, b, c in triples:
            if bits[(a, b)] >> k & 1 and bits[(b, c)] >> k & 1:
                held[k] += 1
                if not bits[(a, c)] >> k & 1:
                    raise SystemExit(f"caseless_ucd: {NAMES[k]} is not transitive at {a!r}, {b!r}, {c!r}")
    matched = [sum(value >> k & 1 for value in bits.values()) for k in range(kinds)]
    d144_not_d145 = [(a, b) for (a, b), v in bits.items() if v & 1 and not v & 2]
    d146_not_d147 = [(a, b) for (a, b), v in bits.items() if identifier and v & 4 and not v & 8]
    for (a, b), v in bits.items():
        if v & 2 and not v & 4:
            raise SystemExit(f"caseless_ucd: D145 holds but D146 does not for {a!r}, {b!r}")
    for a, b in KNOWN_D144_NOT_D145:
        if bits[(a, b)] & 3 != 1:
            raise SystemExit(f"caseless_ucd: the known D144-without-D145 pair {a!r}, {b!r} was not found")
    for a, b in KNOWN_D146_NOT_D147 if identifier else []:
        if bits[(a, b)] & 12 != 4:
            raise SystemExit(f"caseless_ucd: the known D146-without-D147 pair {a!r}, {b!r} was not found")
    return len(bits), triples, held, matched, d144_not_d145, d146_not_d147


def main():
    binary, directory = sys.argv[1], Path(sys.argv[2])
    identifier = "--identifier" in sys.argv[3:]
    ref = reference_module.Reference(directory)
    rows, invariant = ref.self_check(directory)
    if (len(rows), invariant) != (EXPECTED["NormalizationTest lines"], EXPECTED["invariant scalars"]):
        raise SystemExit("caseless_ucd: incomplete Unicode 15.0.0 fixtures")
    print(f"caseless_ucd: the reference passed all {len(rows)} NormalizationTest.txt lines (NFC, NFD, NFKC, NFKD) "
          f"and left {invariant} scalars not in Part 1 unchanged")
    texts, rng = sample(ref)
    strings = [c for row in rows for c in row] + HARD + texts
    scalars, nt = check_strings(binary, ref, identifier, directory, strings, rows)
    forms = "nfd, nfkd and the keys of " + ("D144 to D147" if identifier else "D144 to D146")
    print(f"caseless_ucd: {forms} matched the reference on {scalars} scalars and {len(strings)} strings "
          f"({nt} NormalizationTest.txt strings, whose nfd and nfkd also equal columns 3 and 5; "
          f"{len(HARD)} hard cases; {len(texts)} sampled strings, seed {SEED})")
    pool = list(dict.fromkeys(texts + HARD))
    count, triples, held, matched, d144_not_d145, d146_not_d147 = check_pairs(binary, ref, identifier, pool, rng)
    names = NAMES[:len(held)]
    print(f"caseless_ucd: {count} pairs: every predicate equals the equality of the reference keys; matches per "
          f"relation {dict(zip(names, matched))}")
    print(f"caseless_ucd: each relation is reflexive and symmetric on these pairs and transitive on all "
          f"{len(triples)} triples (triples with both premises: {dict(zip(names, held))}); D145 implies D146"
          + " on every pair")
    example = show(min(d144_not_d145, key=lambda p: (len(p[0]) + len(p[1]), p))) if d144_not_d145 else None
    print(f"caseless_ucd: D144 does not imply D145: {len(d144_not_d145)} ordered pairs match under D144 but not "
          f"D145, for example {example}")
    if identifier:
        example = show(min(d146_not_d147, key=lambda p: (len(p[0]) + len(p[1]), p))) if d146_not_d147 else None
        print(f"caseless_ucd: D146 does not imply D147: {len(d146_not_d147)} ordered pairs match under D146 but "
              f"not D147, for example {example}")


if __name__ == "__main__":
    main()
