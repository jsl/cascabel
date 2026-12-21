"""generate_nfkc_casefold.py must refuse wrong inputs and then write nothing.

Usage: python3 -I tests/nfkc_casefold_refusals.py UNICODE_ROOT UCD_DIR SCRATCH

UNICODE_ROOT is a unicode/ folder holding generate_nfkc_casefold.py, src/lib.rs, versions/ and
LICENSE-UNICODE (this tree, or a planted copy from tests/planted.py). UCD_DIR holds the pinned 15.0.0
DerivedNormalizationProps.txt. Every case runs the generator on an output directory holding a
copy of src/lib.rs (as generate.py writes it) and requires a nonzero exit, the expected message
and no nfkc_cf.txt, nfkc_cf_values.txt or LICENSE-UNICODE afterwards:

- DerivedNormalizationProps.txt with one byte of a comment changed (digest);
- DerivedNormalizationProps.txt missing;
- an output directory with no lib.rs;
- a lib.rs stating UNICODE_VERSION 18.0.0 (the table is 15.0.0 data);
- a lib.rs without the NFKC_CF include lines.

The unchanged inputs must then succeed, in an output directory holding only lib.rs, and leave
both tables and a LICENSE-UNICODE equal to UNICODE_ROOT's beside it (the derived tables carry the
Unicode license whether or not generate.py wrote it there).
"""

from pathlib import Path
import shutil
import subprocess
import sys

NAME = "DerivedNormalizationProps.txt"


def attempt(root, out, ucd):
    result = subprocess.run([sys.executable, "-I", str(root / "generate_nfkc_casefold.py"), str(out), str(ucd)],
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    return result.returncode, result.stdout.decode(errors="replace")


def main():
    root, ucd, scratch = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3])
    if scratch.exists():
        shutil.rmtree(scratch)
    scratch.mkdir(parents=True)
    lib = (root / "src/lib.rs").read_text()
    original = (ucd / NAME).read_bytes()
    changed = bytearray(original)
    changed[original.index(b"# Date:") + 2] ^= 0x20  # "Date" -> "date": a comment byte only

    def setup(name, lib_text=lib, data=original):
        out, directory = scratch / name / "out", scratch / name / "ucd"
        out.mkdir(parents=True)
        directory.mkdir()
        if lib_text is not None:
            (out / "lib.rs").write_text(lib_text)
        if data is not None:
            (directory / NAME).write_bytes(data)
        return out, directory

    cases = [
        ("digest", setup("digest", data=bytes(changed)), "does not match its pinned SHA-256"),
        ("missing", setup("missing", data=None), "No such file"),
        ("no-lib", setup("no-lib", lib_text=None), "holds no lib.rs"),
        ("version", setup("version", lib_text=lib.replace('UNICODE_VERSION: &str = "15.0.0"',
                                                             'UNICODE_VERSION: &str = "18.0.0"')),
         "does not state 'pub const UNICODE_VERSION"),
        ("no-include", setup("no-include", lib_text=lib.replace('include_str!("nfkc_cf.txt")', '""')),
         "does not state 'const NFKC_CF"),
    ]
    for name, (out, directory), message in cases:
        status, text = attempt(root, out, directory)
        written = [p.name for p in out.iterdir() if p.name != "lib.rs"]
        if status == 0 or message not in text or written:
            raise SystemExit(f"nfkc_casefold_refusals: case {name}: exit {status}, wrote {written}, output "
                             f"{text.strip().splitlines()[-1:] if text.strip() else '-'}")
    out, directory = setup("unchanged")
    status, text = attempt(root, out, directory)
    written = sorted(p.name for p in out.iterdir())
    if status != 0 or written != ["LICENSE-UNICODE", "lib.rs", "nfkc_cf.txt", "nfkc_cf_values.txt"]:
        raise SystemExit(f"nfkc_casefold_refusals: case unchanged: exit {status}, output directory {written}, "
                         f"output {text.strip()}")
    if (out / "LICENSE-UNICODE").read_bytes() != (root / "LICENSE-UNICODE").read_bytes():
        raise SystemExit("nfkc_casefold_refusals: case unchanged: LICENSE-UNICODE differs from the tree's")
    shutil.rmtree(scratch)
    print(f"nfkc_casefold_refusals: all {len(cases)} wrong inputs were refused without writing a table, and the "
          f"unchanged inputs succeeded and wrote LICENSE-UNICODE beside the tables")


if __name__ == "__main__":
    main()
