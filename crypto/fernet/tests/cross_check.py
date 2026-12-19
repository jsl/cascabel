#!/usr/bin/env python3
"""Cross-check cascabel_fernet against pyca/cryptography, in both directions.

    PY=python3   (an interpreter that already has `cryptography`)
    $PY -I crypto/fernet/tests/cross_check.py FERNET_CHECK_BINARY SCRATCH_DIR [N] [SEED]

1. pyca -> Rattle: N random Fernet cases (plus AES and CBC cases) made by pyca with chosen
   IVs and times; `fernet_check --cross FILE` must make every token byte for byte and read
   it back.
2. Rattle -> pyca: `fernet_check --emit N SEED` makes N tokens with random keys and IVs from
   the OS; pyca must read each to the same plaintext and timestamp.
Exit 0 only if both pass. Installs nothing, uses no network.
"""
import os, subprocess, sys

sys.dont_write_bytecode = True   # importing scripts/gen_vectors.py must leave no __pycache__ in the checkout

here = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(os.path.dirname(here), "scripts"))


def main():
    if len(sys.argv) < 3:
        raise SystemExit(__doc__)
    binary, scratch = sys.argv[1], sys.argv[2]
    n = int(sys.argv[3]) if len(sys.argv) > 3 else 3000
    seed = int(sys.argv[4]) if len(sys.argv) > 4 else int.from_bytes(os.urandom(4), "big")
    if scratch.startswith("/tmp"):
        raise SystemExit("scratch must not be under /tmp")
    os.makedirs(scratch, exist_ok=True)
    from cryptography.fernet import Fernet
    import cryptography
    import gen_vectors, io, contextlib
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        gen_vectors.differential(seed, n)
    path = os.path.join(scratch, "cross-%d.txt" % seed)
    with open(path, "w") as f:
        f.write(buf.getvalue())
    lines = buf.getvalue().count("\n")
    r = subprocess.run([binary, "--cross", path], capture_output=True, text=True)
    last = r.stdout.strip().splitlines()[-1] if r.stdout.strip() else ""
    print("pyca %s -> Rattle: %d cases (seed %d): %s" % (cryptography.__version__, lines, seed, last))
    ok1 = r.returncode == 0
    if not ok1:
        print(r.stdout[-2000:])
    r = subprocess.run([binary, "--emit", str(n), str(seed)], capture_output=True, text=True)
    bad = 0
    count = 0
    for line in r.stdout.splitlines():
        key, now, pt, tok = line.split(" ")
        pt = b"" if pt == "-" else bytes.fromhex(pt)
        f = Fernet(key.encode())
        try:
            got = f.decrypt(tok.encode())
            ts = f.extract_timestamp(tok.encode())
            if got != pt or ts != int(now):
                bad += 1
        except Exception as e:
            bad += 1
            print("pyca refused a Rattle token:", type(e).__name__, line[:100])
        count += 1
    ok2 = r.returncode == 0 and bad == 0 and count == n
    print("Rattle -> pyca %s: %d tokens, %d mismatched" % (cryptography.__version__, count, bad))
    print("cross check: %s" % ("passed" if ok1 and ok2 else "FAILED"))
    sys.exit(0 if ok1 and ok2 else 1)


if __name__ == "__main__":
    main()
