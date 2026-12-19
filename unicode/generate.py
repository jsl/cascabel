"""Build the optional Unicode crate with the host's pinned Unicode data."""

from pathlib import Path
import shutil
import sys
import unicodedata as u


def generate(out: Path) -> None:
    if u.unidata_version != "15.0.0" or sys.implementation.name != "cpython":
        raise SystemExit("CPython with Unicode 15.0.0 required")
    out.mkdir(parents=True, exist_ok=True)
    props, pairs, decompositions, folds = [], [], [], []
    values = bytearray()
    last = None

    def mapping(rows, code, text):
        data = text.encode()
        if len(values) >= 1 << 24 or len(data) >= 256:
            raise ValueError("Unicode mapping exceeds record width")
        rows.append(f"{code:06x}{len(values):06x}{len(data):02x}")
        values.extend(data)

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
        if 0xD800 <= cp <= 0xDFFF or 0xAC00 <= cp <= 0xD7A3:
            continue
        expanded = u.normalize("NFKD", ch)
        if expanded != ch:
            mapping(decompositions, cp, expanded)
        if ch.casefold() != ch:
            mapping(folds, cp, ch.casefold())
        raw = u.decomposition(ch)
        if raw and not raw.startswith("<"):
            parts = [int(n, 16) for n in raw.split()]
            if len(parts) == 2 and u.normalize("NFC", "".join(map(chr, parts))) == ch:
                pairs.append(f"{parts[0]:06x}{parts[1]:06x}{cp:06x}")

    for name, rows in [
        ("props", props),
        ("pairs", sorted(pairs)),
        ("nfkd", decompositions),
        ("fold", folds),
    ]:
        (out / f"{name}.txt").write_bytes("".join(rows).encode("ascii"))
    (out / "values.txt").write_bytes(values)
    shutil.copyfile(Path(__file__).parent / "LICENSE-UNICODE", out / "LICENSE-UNICODE")
    shutil.copyfile(Path(__file__).parent / "src/lib.rs", out / "lib.rs")


if __name__ == "__main__":
    generate(Path(sys.argv[1]))
