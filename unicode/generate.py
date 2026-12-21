"""Build the optional Unicode crate with the host's pinned Unicode data.

This is *source table generation*: every table is derived from CPython's unicodedata
(Unicode 15.0.0). The independent reference tests (tests/ucd.py) never import unicodedata;
they parse the official UCD files instead.

The first five tables (props, pairs, nfkd, fold, values) are byte-for-byte those of the first
version of this adapter and stay pinned in tests/data.sha256. The tables added later (nfd,
nfd_values, digits) are new files pinned in tests/data-extra.sha256, so the old pins stay valid.
"""

import importlib.util
from pathlib import Path
import shutil
import sys
import unicodedata as u

# Largest number of decomposed scalars per input UTF-8 byte, over every scalar, for both the
# canonical (NFD) and compatibility (NFKD) decompositions, Hangul included. The bounded API
# documents its scratch allocation in terms of this number (src/lib.rs states the same
# constant); generation fails if the data ever exceeds it.
MAX_SCALARS_PER_INPUT_BYTE = 6

# Largest full canonical decomposition of a composite that canonical composition can produce
# (every pair composite, and Hangul syllables). The bounded API refuses an output limit below
# ceil(D / this) bytes before allocating its scratch; src/lib.rs states the same constant.
MAX_DECOMPOSED_PER_OUTPUT_SCALAR = 4


def refuse_mixed_versions(out: Path, version: str) -> None:
    """One output directory holds one Unicode data version: refuses, before anything is written,
    when `out` already holds generated output of another version (generate_grapheme.mixed_versions,
    for example an 18.0.0 grapheme.rs from generate_grapheme.py)."""
    sys.dont_write_bytecode = True
    spec = importlib.util.spec_from_file_location("generate_grapheme", Path(__file__).parent / "generate_grapheme.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    module.refuse_mixed_versions(out, version, "generate")


def utf8_len(text: str) -> int:
    return len(text.encode())


def generate(out: Path) -> None:
    if u.unidata_version != "15.0.0" or sys.implementation.name != "cpython":
        raise SystemExit("CPython with Unicode 15.0.0 required")
    source = (Path(__file__).parent / "src/lib.rs").read_text()
    for line in (f"pub const MAX_SCALARS_PER_INPUT_BYTE: usize = {MAX_SCALARS_PER_INPUT_BYTE};",
                 f"const MAX_DECOMPOSED_PER_OUTPUT_SCALAR: usize = {MAX_DECOMPOSED_PER_OUTPUT_SCALAR};",
                 f'pub const UNICODE_VERSION: &str = "{u.unidata_version}";'):
        if source.count(line) != 1:
            raise SystemExit(f"src/lib.rs does not state {line!r}")
    refuse_mixed_versions(out, u.unidata_version)
    out.mkdir(parents=True, exist_ok=True)
    props, pairs, decompositions, folds = [], [], [], []
    canonical, digit_zeros, nd_count = [], [], 0
    values = bytearray()
    canonical_values = bytearray()
    last = None

    def mapping(rows, store, code, text):
        data = text.encode()
        if len(store) >= 1 << 24 or len(data) >= 256:
            raise ValueError("Unicode mapping exceeds record width")
        rows.append(f"{code:06x}{len(store):06x}{len(data):02x}")
        store.extend(data)

    for cp in range(0x110000):
        ch = chr(cp)
        flags = (
            u.combining(ch)
            | (u.category(ch).startswith("C") << 8)
            | (ch.isspace() << 9)
        )
        if flags != last:
            props.append(f"{cp:06x}{flags:03x}")
            last = flags
        # Unicode decimal digit value: general category Nd has a decimal value 0..9 and nothing
        # else has one (checked here for this data, not assumed).
        if u.category(ch) == "Nd":
            nd_count += 1
            if u.decimal(ch, None) is None:
                raise ValueError(f"Nd without decimal value at U+{cp:04X}")
            if u.decimal(ch) == 0:
                digit_zeros.append(cp)
        elif u.decimal(ch, None) is not None:
            raise ValueError(f"decimal value outside Nd at U+{cp:04X}")
        if 0xD800 <= cp <= 0xDFFF:
            continue
        for form in ("NFD", "NFKD"):
            if len(u.normalize(form, ch)) > MAX_SCALARS_PER_INPUT_BYTE * utf8_len(ch):
                raise ValueError(f"{form} expansion bound exceeded at U+{cp:04X}")
        # Case folding never maps a scalar to nothing (the bounded API relies on it).
        if not ch.casefold():
            raise ValueError(f"case folding deletes U+{cp:04X}")
        if 0xAC00 <= cp <= 0xD7A3:
            if len(u.normalize("NFD", ch)) > MAX_DECOMPOSED_PER_OUTPUT_SCALAR:
                raise ValueError(f"composite decomposition bound exceeded at U+{cp:04X}")
            continue
        expanded = u.normalize("NFKD", ch)
        if expanded != ch:
            mapping(decompositions, values, cp, expanded)
        if ch.casefold() != ch:
            mapping(folds, values, cp, ch.casefold())
        raw = u.decomposition(ch)
        if raw and not raw.startswith("<"):
            parts = [int(n, 16) for n in raw.split()]
            if len(parts) == 2 and u.normalize("NFC", "".join(map(chr, parts))) == ch:
                pairs.append(f"{parts[0]:06x}{parts[1]:06x}{cp:06x}")
                if len(u.normalize("NFD", ch)) > MAX_DECOMPOSED_PER_OUTPUT_SCALAR:
                    raise ValueError(f"composite decomposition bound exceeded at U+{cp:04X}")
                # Composition never lengthens UTF-8 (documented in USAGE.md; checked here).
                if utf8_len(ch) > utf8_len(chr(parts[0])) + utf8_len(chr(parts[1])):
                    raise ValueError(f"composition lengthens UTF-8 at U+{cp:04X}")
        # Full canonical decomposition, for NFC. Compatibility mappings never enter this table.
        full = u.normalize("NFD", ch)
        if full != ch:
            mapping(canonical, canonical_values, cp, full)

    # Each Nd zero starts a run of ten consecutive digits 0..9, runs do not overlap, and the
    # runs cover every Nd scalar. The table stores only each run's zero.
    covered = set()
    for zero in digit_zeros:
        for k in range(10):
            ch = chr(zero + k)
            if u.category(ch) != "Nd" or u.decimal(ch) != k or zero + k in covered:
                raise ValueError(f"decimal digits at U+{zero:04X} are not one run of ten")
            covered.add(zero + k)
    if len(covered) != nd_count:
        raise ValueError("decimal digit runs do not cover every Nd scalar")

    for name, rows in [
        ("props", props),
        ("pairs", sorted(pairs)),
        ("nfkd", decompositions),
        ("fold", folds),
        ("nfd", canonical),
        ("digits", [f"{zero:06x}" for zero in digit_zeros]),
    ]:
        (out / f"{name}.txt").write_bytes("".join(rows).encode("ascii"))
    (out / "values.txt").write_bytes(values)
    (out / "nfd_values.txt").write_bytes(canonical_values)
    shutil.copyfile(Path(__file__).parent / "LICENSE-UNICODE", out / "LICENSE-UNICODE")
    shutil.copyfile(Path(__file__).parent / "src/lib.rs", out / "lib.rs")


if __name__ == "__main__":
    generate(Path(sys.argv[1]))
