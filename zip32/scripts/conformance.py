#!/usr/bin/env python3
"""Conformance checks for `shed_zip32`. Runtime test evidence only, not proof evidence.

Usage:
    PYTHONDONTWRITEBYTECODE=1 python3 -I -B zip32/scripts/conformance.py \
        <CANDIDATE_BIN> <T91_BIN> <OUT_DIR> [--planted-control]

<CANDIDATE_BIN> and <T91_BIN> are `zip32_conformance` built unproved from the candidate tree
and from the t91 reference tree with the same harness. The sources that run are the same in
both, so the two files may be identical: the differential then shows only that nothing changed.
Python 3 standard library and Info-ZIP `unzip` only.

Stages: the six audit case files; the audit's 41-row fixture table (t91 column); a
differential against t91 over those fixtures and 60,000 generated inputs (seed 56); writer
output read by `zipfile` and `unzip`; `zipfile` output read by the crate.

Exit status: 0 all checks passed, 1 a check failed, 2 usage or environment error.
With --planted-control one expectation per stage is deliberately corrupted: the script must
then exit 1. It exits 3 if some stage did not notice its corrupted expectation.
"""

import collections
import io
import pathlib
import random
import struct
import subprocess
import sys
import zipfile
import zlib

HERE = pathlib.Path(__file__).resolve().parent
FIXTURES = HERE.parent / "tests" / "fixtures"
sys.path.insert(0, str(FIXTURES))
from audit_fixtures import fx  # noqa: E402
from audit_oracle import Bad, build, field, parse  # noqa: E402

PLANT = False
passed = collections.Counter()
failed = collections.Counter()

# Case file name -> (audit fixture name, expected verdict: error code, or list of names).
CASES = {
    "different_content": ("different content", "zip32.unsupported_profile"),
    "locator_only": ("locator only", "zip32.unsupported_profile"),
    "unicode_path": ("unicode path", "zip32.unsupported_profile"),
    "unicode_path_collision": ("unicode path collision", "zip32.unsupported_profile"),
    "zip64_smuggle": ("zip64 smuggle", "zip32.unsupported_profile"),
    "symlink_attr": ("symlink attr", [b"link"]),
}

# Info-ZIP truncates member names of 4096 bytes or more (PATH_MAX).
UNZIP_NAME_LIMIT = 4095


def check(stage, ok, what):
    if ok:
        passed[stage] += 1
    else:
        failed[stage] += 1
        if failed[stage] <= 5:
            print(f"FAIL [{stage}] {what}"[:300])


def pack(records):
    return b"".join(struct.pack("<I", len(r)) + r for r in records)


def run(argv):
    return subprocess.run([str(a) for a in argv], capture_output=True)


def harness(binary, mode, path):
    r = run([binary, mode, path])
    if r.returncode != 0:
        print(f"harness failed: {binary} {mode} rc={r.returncode} {r.stdout[-200:]!r} {r.stderr[-200:]!r}")
        sys.exit(2)
    return r.stdout


def lines_of(raw, count, what):
    lines = raw.decode("ascii").split("\n")
    assert lines.pop() == "", what
    if len(lines) != count:
        print(f"{what}: {len(lines)} result lines for {count} inputs")
        sys.exit(2)
    return lines


def entries_of(line):
    """'OK n:d:crc:off:ver:time:date ...' -> [(name, data, crc, off, ver, time, date)]."""
    out = []
    for item in line.split(" ")[1:]:
        f = item.split(":")
        out.append((bytes.fromhex(f[0]), bytes.fromhex(f[1]), *map(int, f[2:])))
    return out


def table_form(line):
    """The notation of the audit's run.log (first hex digit of the output follows 'OK ')."""
    if line.startswith("ERR"):
        return line[:4] + line[10:]
    return (line[:4] + " ".join(e[0].decode("latin1") for e in entries_of(line))).rstrip()


def agrees_with_oracle(line, data):
    try:
        want = parse(data, extras=False)
    except Bad as e:
        return line == f"ERR zip32.{e}"
    return line.startswith("OK") and [e[:4] for e in entries_of(line)] == [w[:4] for w in want]


def stage_cases(cand, out):
    names = list(CASES)
    blobs = [(FIXTURES / f"{n}.zip").read_bytes() for n in names]
    p = out / "cases.bin"
    p.write_bytes(pack(blobs))
    results = {"corpus": lines_of(harness(cand, "corpus", p), len(blobs), "cases")}
    for i, n in enumerate(names):
        fixture, want = CASES[n]
        if PLANT and n == "symlink_attr":
            want = [b"planted-wrong-name"]
        check("cases", blobs[i] == fx[fixture], f"{n}: case file differs from the audit builder's bytes")
        for mode, lines in results.items():
            line = lines[i]
            if isinstance(want, str):
                ok = line == f"ERR {want}"
            else:
                ok = line.startswith("OK") and [e[0] for e in entries_of(line)] == want
            check("cases", ok, f"{n} ({mode}): got {line[:80]!r}, want {want!r}")


def stage_table(cand, ref, out):
    rows = [r.split("\t") for r in (FIXTURES / "t91_table.tsv").read_text().splitlines()]
    check("table", len(rows) == 41 and [r[0] for r in rows] == list(fx), "41 rows in the builder's order")
    if PLANT:
        rows[1][1] = "ERR crc_mismatch"
    p = out / "table.bin"
    p.write_bytes(pack(list(fx.values())))
    for label, binary in (("candidate", cand), ("t91", ref)):
        lines = lines_of(harness(binary, "corpus", p), len(fx), label)
        for (name, want), line in zip(rows, lines):
            got = table_form(line)
            check("table", got == want, f"{label} {name}: got {got!r}, want {want!r}")


def generated_corpus():
    """The 60,000 inputs of the audit's run.py (seed 56), same order of random draws."""
    rng = random.Random(56)
    base = [fx[k] for k in fx if len(fx[k]) < 2000]
    cs = []

    def rx():
        k = rng.random()
        if k < .5:
            return b""
        chain = b"".join(
            field(rng.choice([0, 1, 9, 0x5455, 0x7075, 0x0100]), rng.randbytes(rng.randrange(5)))
            for _ in range(rng.randrange(1, 4)))
        return chain + (b"\0" * rng.randrange(1, 4) if rng.random() < .15 else b"")

    for i in range(60000):
        if i % 2:
            c = bytearray(rng.choice(base))
            for _ in range(rng.randrange(1, 4)):
                q = rng.randrange(len(c))
                k = rng.random()
                if k < .6:
                    c[q] = rng.choice([0, 1, 2, 20, 21, 255, rng.randrange(256)])
                elif k < .8:
                    del c[q]
                else:
                    c.insert(q, rng.randrange(256))
                if not c:
                    c = bytearray(b"x")
            cs.append(bytes(c))
        else:
            es = []
            for _ in range(rng.randrange(4)):
                e = dict(name=rng.choice([b"a", b"b/c", b"d.e", b"..", b"f/", b"g h", b"", b"x" * 70]),
                         data=rng.randbytes(rng.randrange(9)), lx=rx(), cx=rx())
                if rng.random() < .3:
                    e[rng.choice(["l_", "c_"]) + rng.choice(
                        ["ver", "flags", "method", "time", "date", "crc", "comp", "unc", "nlen", "xlen"])
                      ] = rng.choice([0, 1, 20, 21, 65535])
                if rng.random() < .1:
                    e["c_" + rng.choice(["off", "clen", "disk", "ea", "made"])] = rng.choice([0, 1, 33, 65535])
                es.append(e)
            eocd = None
            if rng.random() < .1:
                eocd = {rng.choice(["n1", "n2", "off", "size", "disk", "clen"]): rng.choice([0, 1, 2, 65535])}
            cs.append(build(es, eocd=eocd))
    return cs


def stage_differential(cand, ref, out):
    corpus = list(fx.values()) + generated_corpus()
    p = out / "corpus.bin"
    p.write_bytes(pack(corpus))
    cand_raw = harness(cand, "corpus", p)
    ref_raw = harness(ref, "corpus", p)
    (out / "candidate.lines").write_bytes(cand_raw)
    (out / "t91.lines").write_bytes(ref_raw)
    c = lines_of(cand_raw, len(corpus), "candidate")
    r = lines_of(ref_raw, len(corpus), "t91")
    if PLANT:
        r[0] = "ERR zip32.truncated"
    for i in range(len(corpus)):
        check("diff-t91", c[i] == r[i], f"input {i}: candidate {c[i][:80]!r} t91 {r[i][:80]!r}")
    if PLANT:
        c[0] = "ERR zip32.truncated"
    for i, data in enumerate(corpus):
        check("oracle", agrees_with_oracle(c[i], data), f"input {i}: candidate disagrees with oracle: {c[i][:80]!r}")
    if not PLANT:
        check("diff-t91", cand_raw == ref_raw, "raw candidate and t91 output bytes differ")
    outcomes = collections.Counter(x.split()[1] if x.startswith("ERR") else "OK" for x in c)
    print(f"differential inputs: {len(fx)} fixtures + {len(corpus) - len(fx)} generated; candidate outcomes: "
          + ", ".join(f"{k} {v}" for k, v in sorted(outcomes.items())))


NAME_BYTES = bytes(b for b in range(33, 127) if b not in b"\\:/")


def random_name(rng, used):
    while True:
        segs = []
        for _ in range(rng.choice([1, 1, 1, 2, 3, 6])):
            seg = bytes(rng.choice(NAME_BYTES) for _ in range(rng.choice([1, 2, 3, 8, 20])))
            segs.append(b"f" if seg in (b".", b"..") else seg)
        name = b"/".join(segs)
        if name not in used:
            used.add(name)
            return name


def writer_sets():
    rng = random.Random(1056)
    sets = [[], [(b"e", b"")], [(b"e1", b""), (b"d/e2", b""), (b"e3", b"")]]
    sets.append([(bytes([b]), bytes([b]) * (b % 5)) for b in NAME_BYTES if b != ord(".")])
    sets.append([(b"n" * n, b"len %d" % n) for n in (1, 2, 255, 256, 1024, UNZIP_NAME_LIMIT)])
    sets.append([(b"a/b/c/d/e/f/g/h.txt", b"deep"), (b"a/b/sibling.", b""), (b".hidden/x", b"h"),
                 (b"dir.../dots", b"."), (b"a", b"file and dir"), (b"A", b"case"), (b"CON", b""), (b"...", b"3")])
    sets.append([(b"all-bytes.bin", bytes(range(256)) * 4), (b"magic.bin", b"PK\3\4PK\1\2PK\5\6PK\6\7" * 3),
                 (b"zeros.bin", bytes(70000)), (b"random.bin", rng.randbytes(65536)),
                 (b"big.bin", rng.randbytes(1 << 20))])
    sets.append([(b"m/%04d" % i, b"%d" % i) for i in range(3000)])
    for _ in range(120):
        used = set()
        sets.append([(random_name(rng, used), rng.randbytes(rng.choice([0, 1, 7, 100, 3000])))
                     for _ in range(rng.choice([1, 2, 3, 5, 12]))])
    # Beyond Info-ZIP's name limit: exact with zipfile, truncated (with a warning) by unzip.
    sets.append([(b"L" * (UNZIP_NAME_LIMIT + 1), b"4096")])
    sets.append([(b"M" * 65535, b"65535")])
    return sets


def encode_set(entries):
    return struct.pack("<I", len(entries)) + b"".join(
        struct.pack("<I", len(n)) + n + struct.pack("<I", len(d)) + d for n, d in entries)


def unzip_pattern(name):
    """Escapes Info-ZIP's wildcard characters, and a leading '-' that would read as an option."""
    pattern = name.replace("[", "[[]").replace("*", "[*]").replace("?", "[?]")
    return "[-]" + pattern[1:] if pattern.startswith("-") else pattern


def stage_writer(cand, out):
    sets = writer_sets()
    p = out / "sets.bin"
    p.write_bytes(pack([encode_set(s) for s in sets]))
    d = out / "written"
    d.mkdir(exist_ok=True)
    r = run([cand, "write", p, d])
    check("writer", r.returncode == 0 and r.stdout == b"WROTE %d\n" % len(sets), f"harness write: {r.stdout[-200:]!r}")
    if r.returncode != 0:
        return
    if PLANT:
        sets[2] = [(sets[2][0][0], b"planted")] + sets[2][1:]
    entries_total = members = long_sets = 0
    for i, entries in enumerate(sets):
        path = d / f"{i}.zip"
        names = [n.decode("ascii") for n, _ in entries]
        datas = [x for _, x in entries]
        entries_total += len(entries)
        with zipfile.ZipFile(path) as z:
            infos = z.infolist()
            check("writer", z.testzip() is None, f"set {i}: testzip")
            check("writer", [x.filename for x in infos] == names, f"set {i}: zipfile names")
            check("writer", [z.read(x) for x in infos] == datas, f"set {i}: zipfile payloads")
            check("writer", [x.CRC for x in infos] == [zlib.crc32(x) for x in datas], f"set {i}: CRC")
        t = run(["unzip", "-t", path])
        z1 = run(["unzip", "-Z1", path])
        pa = run(["unzip", "-p", path])
        if not entries:
            for label, res in (("-t", t), ("-Z1", z1), ("-p", pa)):
                check("writer", res.returncode == 1 and b"empty" in (res.stdout + res.stderr).lower(),
                      f"set {i}: unzip {label} on empty archive rc={res.returncode}")
            continue
        if any(len(n) > UNZIP_NAME_LIMIT for n in names):
            long_sets += 1
            for label, res in (("-t", t), ("-Z1", z1), ("-p", pa)):
                check("writer", res.returncode == 1, f"set {i}: unzip {label} long name rc={res.returncode}")
            check("writer", b"filename too long" in z1.stderr, f"set {i}: unzip -Z1 long-name warning")
            check("writer", pa.stdout == b"".join(datas), f"set {i}: unzip -p long-name payload")
            continue
        check("writer", t.returncode == 0 and b"No errors detected" in t.stdout, f"set {i}: unzip -t rc={t.returncode}")
        check("writer", z1.returncode == 0 and z1.stdout == b"".join(n + b"\n" for n, _ in entries),
              f"set {i}: unzip -Z1 rc={z1.returncode}")
        check("writer", pa.returncode == 0 and pa.stdout == b"".join(datas), f"set {i}: unzip -p all rc={pa.returncode}")
        # Per member (first 40 of each set).
        for n, (raw, data) in list(zip(names, entries))[:40]:
            m = run(["unzip", "-p", path, unzip_pattern(n)])
            members += 1
            check("writer", m.returncode == 0 and m.stdout == data, f"set {i}: unzip -p {n!r} rc={m.returncode}")
    print(f"writer: {len(sets)} archives, {entries_total} entries, {members} single-member unzip reads, "
          f"{long_sets} archives past unzip's {UNZIP_NAME_LIMIT}-byte name limit, 1 empty")


def stage_reverse(cand, out):
    rng = random.Random(2056)
    sets = writer_sets()
    blobs = []
    for entries in sets:
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_STORED) as z:
            for n, data in entries:
                when = (rng.randrange(1980, 2108), rng.randrange(1, 13), rng.randrange(1, 29),
                        rng.randrange(24), rng.randrange(60), rng.randrange(0, 60, 2))
                z.writestr(zipfile.ZipInfo(n.decode("ascii"), date_time=when), data,
                           compress_type=zipfile.ZIP_STORED)
        blobs.append(buf.getvalue())
    p = out / "reverse.bin"
    p.write_bytes(pack(blobs))
    lines = lines_of(harness(cand, "corpus", p), len(blobs), "reverse")
    if PLANT:
        sets[1] = [(b"e", b"planted")]
    accepted = 0
    for i, (entries, line) in enumerate(zip(sets, lines)):
        ok = line.startswith("OK")
        accepted += ok
        check("reverse", ok, f"set {i}: zipfile archive refused: {line[:80]!r}")
        if ok:
            check("reverse", [e[:2] for e in entries_of(line)] == entries, f"set {i}: recovered content differs")
    print(f"reverse: {accepted}/{len(blobs)} zipfile ZIP_STORED archives accepted")


def main():
    global PLANT
    args = [a for a in sys.argv[1:] if a != "--planted-control"]
    PLANT = "--planted-control" in sys.argv[1:]
    if len(args) != 3:
        print(__doc__, file=sys.stderr)
        sys.exit(2)
    cand, ref = (pathlib.Path(a).resolve() for a in args[:2])
    out = pathlib.Path(args[2]).resolve()
    out.mkdir(parents=True, exist_ok=True)

    stage_cases(cand, out)
    stage_table(cand, ref, out)
    stage_differential(cand, ref, out)
    stage_writer(cand, out)
    stage_reverse(cand, out)

    stages = ["cases", "table", "diff-t91", "oracle", "writer", "reverse"]
    for s in stages:
        print(f"{s:13} {passed[s]} passed, {failed[s]} failed")
    print(f"conformance: {sum(passed.values())} passed, {sum(failed.values())} failed")
    if PLANT:
        missed = [s for s in stages if not failed[s]]
        if missed:
            print(f"planted control NOT detected in: {', '.join(missed)}")
            sys.exit(3)
        print("planted control: every corrupted expectation was detected; exiting 1")
    sys.exit(1 if sum(failed.values()) else 0)


if __name__ == "__main__":
    main()
