"""Deletes, in a COPY of the crate, exactly the functional clauses that are still open (see
../../PROOF-STATUS.md), so that the full build checks everything else and gives a verdict.
This is a weaker contract on purpose; it is NOT the crate and must never replace it."""
import sys
root = sys.argv[1]
p = root + '/src/lib.rt'
s = open(p).read()
def cut(a, b=""):
    global s
    assert s.count(a) == 1, a
    s = s.replace(a, b)
cut("""    ensures accepted { (v : JValue) → result ≡ Ok v → Accepts default_limits input.now v }
""")
cut("""    ensures rejected { (e : types.Error) → result ≡ Err e → Rejects default_limits input.now }
""")
cut("""    ensures accepted { (v : JValue) → result ≡ Ok v → Accepts limits input.now v }
""")
cut("""    ensures rejected { (e : types.Error) → result ≡ Err e → Rejects limits input.now }
""")
i = s.index("    ensures ok {\n        (s : List ℕ) (end : ℕ) → result ≡ Ok (s, end)")
j = s.index("    }\n", i) + 6
s = s[:i] + "    ensures ok { (s : List ℕ) (end : ℕ) → result ≡ Ok (s, end) → (start < end) × (end ≤ length input.now) }\n" + s[j:]
i = s.index("    ensures err {\n        (e : types.Error) → result ≡ Err e\n        → (end : ℕ) (s : List ℕ)")
j = s.index("    }\n", i) + 6
s = s[:i] + s[j:]
open(p, 'w').write(s)
p = root + '/proofs/RoundTrip.antt'
s = open(p).read()
s = s[:s.index("pub unambiguous")]
open(p, 'w').write(s)
print("stripped", root)
