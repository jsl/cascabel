#!/usr/bin/env python3
"""Paired proof controls for the finding-8 patch.

Each control changes a temporary copy of zip32/ and builds it strictly. The copies are new
folders, zip32/planted_tmp*, that this run creates under names nobody else holds. It removes
only those. Two positive controls, seven negative. `accept` controls must prove. `refuse` controls must fail with the named
text, first reported in the named file.

Usage: BAZEL=<bazel> RATTLE_CHECKOUT=<folder with build/rattle> \
    python3 -B zip32/scripts/check_located.py TREE LOGDIR [NAME-PART ...]
"""
import os, pathlib, re, shutil, signal, subprocess, sys, tempfile, time
tree, logs = pathlib.Path(sys.argv[1]).resolve(), pathlib.Path(sys.argv[2]).resolve()
z = tree / "zip32"
logs.mkdir(parents=True, exist_ok=True)
LOC, RD, LIB, SP, CO = "proofs/Located.antt", "src/reader.rt", "proofs/Lib.antt", "specs/Lib.antt", "src/codec.rt"
# The statement as a clause of the production function. Only this temporary copy has it.
CLAUSE = '''    ensures ok_located {
        (out : List types.reader-ParsedEntry) (k : ℕ) (e : types.reader-ParsedEntry) →
            result ≡ Ok out →
                get_elem? out k ≡ Some e →
                    specs.LocatedAgreement bytes.now (specs.parsed_specs_of out) %s (specs.parsed_spec_of e)
    }
'''
FIRST = "    ensures ok_local_first {\n"
def link(k):
    """Overlay: definitions move to specs/, the clause goes on parse_archive, the lemma answers it."""
    def once(s, a, b):
        assert s.count(a) == 1, (a, s.count(a)); return s.replace(a, b)
    def f(t):
        loc = t[LOC]; a = loc.index("-- Agreement at the exact position"); b = loc.index("-- A local header that parses")
        defs = loc[a:b]
        loc = loc[:a] + loc[b:]
        t[LOC] = once(loc, "from Rattle.shed_zip32.specs use\n", "from Rattle.shed_zip32.specs use\n    EntryLocatedAt, LocatedAgreement, central_prefix_len, local_prefix_len,\n")
        t[SP] = t[SP].rstrip() + "\n\n" + defs
        assert t[RD].count(FIRST) == 1
        t[RD] = t[RD].replace(FIRST, CLAUSE % k + FIRST)
        s = t[LIB]
        a = s.index("pub reader-parse_archive-returns-clause-ok_agreement {"); b = s.index("pub reader-parse_archive-returns-clause-ok_local_first {")
        blk = s[a:b].replace("clause-ok_agreement", "clause-ok_located").replace("known out h_out k e hk =", "known out k e h_out hk =")
        old = "parse_archive_spec-local-central-agreement known.args.bytes.now (parsed_specs_of out) h_spec k (parsed_spec_of e) h_map"
        assert blk.count(old) == 1
        blk = blk.replace(old, "parse_archive_spec-located known.args.bytes.now (parsed_specs_of out) k (parsed_spec_of e) h_spec h_map")
        s = s[:b] + blk + s[b:]
        s = once(s, "    reader-parse_archive-returns-clause-ok_local_first-goal,\n", "    reader-parse_archive-returns-clause-ok_local_first-goal,\n    reader-parse_archive-returns-clause-ok_located-goal,\n")
        t[LIB] = once(s, "from Rattle.shed_zip32.crate.proofs.LocalProgress use\n", "from Rattle.shed_zip32.crate.proofs.Located use parse_archive_spec-located\nfrom Rattle.shed_zip32.crate.proofs.LocalProgress use\n")
    return f
def sub(*edits):
    def f(t):
        for p, a, b in edits:
            assert t[p].count(a) == 1, (p, a, t[p].count(a)); t[p] = t[p].replace(a, b)
    return f
X = " || extra_len != 0 {"
CONTROLS = [
 ("unchanged copy", "accept", sub(), None, None),
 ("production link: clause on parse_archive", "accept", link("k"), None, None),
 ("production link: clause names entry k + 1", "refuse", link("(k + 1)"), LIB, "has `(k + 1)` (expected)"),
 ("statement: central record one byte short", "refuse", sub((LOC, "(suc k) = 46 + length e.name", "(suc k) = 45 + length e.name")), LOC, "`45`"),
 ("statement: local record one byte short", "refuse", sub((LOC, "(suc k) = 30 + length e.name", "(suc k) = 29 + length e.name")), LOC, "`29`"),
 ("statement: wrong extra-length offset", "refuse", sub((LOC, "× (read_le16_opt buf (local_at + 28) ≡ Some 0)", "× (read_le16_opt buf (local_at + 26) ≡ Some 0)")), LOC, "local_pos + 26"),
 ("statement: payload ends before the directory", "refuse", sub((LOC, "length e.«data» ≤ cd_offset)", "length e.«data» + 1 ≤ cd_offset)")), LOC, "omega only (u.8, h_lhn, h_lhs)"),
 ("model and code accept local extra fields", "refuse", sub(
   (CO, "    if ver > VERSION_NEEDED || flags != 0 || method != 0" + X, "    if ver > VERSION_NEEDED || flags != 0 || method != 0 {"),
   (SP, "not (eqb method 0) || not (eqb extra_len 0))", "not (eqb method 0))")), LOC, "| parse_local_header-no-extra buf pos h h_ok ="),
 ("model and code accept central extra fields", "refuse", sub(
   (CO, "\n        || extra_len != 0\n        || comment_len != 0\n", "\n        || comment_len != 0\n"),
   (SP, "not (eqb extra_len 0) || not (eqb comment_len 0) || not (eqb disk 0))", "not (eqb comment_len 0) || not (eqb disk 0))")), LOC, "| parse_central_header-no-extra buf pos h h_ok ="),
]
want = sys.argv[3:]
picked = [c for c in CONTROLS if not want or any(w in c[0] for w in want)]
if not picked: sys.exit("no control matches")
bazel_bin, checkout = os.environ["BAZEL"], os.environ["RATTLE_CHECKOUT"]
dirs = []  # only folders that this run created
def stop(sig, _): sys.exit(128 + sig)  # so that `finally` also runs on SIGTERM
signal.signal(signal.SIGTERM, stop)
def slug(n): return re.sub(r"[^a-z0-9]+", "-", n.lower()).strip("-")
def bazel(*args):
    r = subprocess.run([bazel_bin, "build", "--override_module=rattle=" + checkout, *args], cwd=tree, capture_output=True, text=True)
    return r.returncode, r.stdout + r.stderr
bad = 0
try:
    for name, kind, fn, where, text in picked:
        # mkdtemp makes the folder or fails: it never returns one that exists. Names are [a-z0-9_].
        d = pathlib.Path(tempfile.mkdtemp(prefix="planted_tmp", dir=z)); dirs.append(d)
        shutil.copytree(z, d, dirs_exist_ok=True, ignore=shutil.ignore_patterns("tests", "broken", "scripts", "examples", "planted_tmp*", ".git"))
        t = {p: (d / p).read_text() for p in (LOC, RD, LIB, SP, CO)}
        fn(t)
        for p, s in t.items(): (d / p).write_text(s)
    # One run builds every copy (bazel limits the jobs). Each verdict then comes from that copy's own target.
    t0 = time.time()
    rc, out = bazel("--keep_going", *[f"//zip32/{d.name}:shed_zip32" for d in dirs])
    (logs / "all.log").write_text(out); print(f"batch rc={rc} ({time.time()-t0:.0f}s)", flush=True)
    for (name, kind, fn, where, text), d in zip(picked, dirs):
        rc, out = bazel(f"//zip32/{d.name}:shed_zip32")
        (logs / (slug(name) + ".log")).write_text(out)
        if kind == "accept": good, note = rc == 0, "proved" if rc == 0 else "NOT PROVED"
        else:
            m = re.search(r"-->\s*\S*/" + d.name + r"/([^:]+):(\d+)", out)
            i = out.find("\nerror"); first = out[i:i + 2500] if i >= 0 else ""
            good = rc != 0 and bool(m) and m.group(1) == where and text in first
            note = f"refused at {m.group(1)}:{m.group(2)}" if good else f"INVALID rc={rc} at {m and m.group(0)}"
        bad += not good
        print(f"{'ok  ' if good else 'FAIL'} {kind:6} {name}: {note}", flush=True)
finally:
    for d in dirs: shutil.rmtree(d, ignore_errors=True)
print("controls:", "all as expected" if not bad else f"{bad} NOT as expected"); sys.exit(bool(bad))
