"""Compile a local consumer from selected, pinned Git blobs only."""
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


def stage(dest, repos):
    for line in (HERE / "pins.txt").read_text().splitlines():
        name, rev, path, digest = line.split()
        git = ["git", "--no-replace-objects", "-C", repos[name]]
        if not subprocess.check_output(git + ["ls-tree", rev, "--", path]).startswith(b"100644 blob "):
            raise SystemExit(f"missing or non-regular file: {name}/{path}")
        data = subprocess.check_output(git + ["cat-file", "blob", f"{rev}:{path}"])
        if hashlib.sha256(data).hexdigest() != digest:
            raise SystemExit(f"SHA-256 mismatch: {name}/{path}")
        target = dest / name / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)


def check(dest):
    lib = Path(os.environ["RATTLE_LIBRARY"]).resolve()
    binary = dest / "check"
    subprocess.run([
        os.environ["RATTLE"], "build", "--unproved", "--crate-name", "upstream_check",
        "--output", binary, "--library-crates", "core,os,access,heap,global,alloc,std",
        f"core={lib}/core/src/lib.rt",
        f"os={lib}/os/src/lib.rt,core",
        f"access={lib}/access/src/lib.rt,core,os",
        f"heap={lib}/heap/src/lib.rt,core,access,os",
        f"global={lib}/global/src/lib.rt,core",
        f"alloc={lib}/alloc/src/lib.rt,core,global",
        f"std={lib}/std/src/lib.rt,core,access,alloc,global,heap,os",
        f"coilcsv={dest}/coilcsv/coilcsv/src/lib.rt,core,std",
        f"rattle_bytes={dest}/rattle-bytes/src/lib.rt,core,std",
        f"contact_import={HERE}/contacts.rs,core,std,coilcsv",
        "cascabel_csv=csv/src/lib.rt,core,std",
        "db_schema=db/schema/src/lib.rt,core,std",
        "db_query=db/query/src/lib.rt,core,std,db_schema",
        "cascabel_crypto=crypto/src/lib.rt,core,std",
        "db_postgres_wire=db/postgres/src/lib.rt,core,std,db_schema,db_query,cascabel_crypto",
        f"upstream_check={HERE}/main.rs,core,std,cascabel_csv,db_postgres_wire,contact_import,rattle_bytes",
    ], cwd=ROOT, check=True)
    subprocess.run([binary], cwd=dest, check=True)


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: check.py COILCSV_REPO RATTLE_BYTES_REPO")
    with tempfile.TemporaryDirectory(dir=os.environ["CASCABEL_SCRATCH"]) as directory:
        out = Path(directory).resolve()
        stage(out, {"coilcsv": sys.argv[1], "rattle-bytes": sys.argv[2]})
        check(out)
