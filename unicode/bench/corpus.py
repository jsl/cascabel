"""Write deterministic benchmark corpora (UTF-8) for the Unicode adapter.

Usage: python3 -I corpus.py OUTDIR [BYTES]
       python3 -I corpus.py --scripts OUTDIR [BYTES]
Each corpus is built from a fixed seed and fixed character pools, so the files are identical on
every run with the same Python version. They are synthetic; no real names or data.

Besides the three random corpora, two fixed worst cases are written:
  worst_fdfa.txt  U+FDFA repeated: 3 input bytes decompose (NFKD) to 18 scalars, the maximum
                  MAX_SCALARS_PER_INPUT_BYTE = 6 per input byte, so the normalization scratch
                  reaches its documented bound. Its NFKC is 11 times the input in bytes.
  marks.txt       one base letter followed by a single run of combining marks of mixed classes,
                  which canonical ordering must sort as one run.

With --scripts, OUTDIR instead gets three corpora of scalars drawn uniformly from one block each
(fixed seed, no separators), for scripts the corpora above hardly contain:
  cjk.txt         CJK Unified Ideographs U+4E00..U+9FFF: three bytes each, no decomposition.
  fullwidth.txt   Halfwidth and Fullwidth Forms U+FF01..U+FF5E: each NFKC-decomposes to ASCII.
  math_alnum.txt  Mathematical Alphanumeric Symbols U+1D400..U+1D7FF: four bytes each, nearly all
                  with a <font> compatibility decomposition (the block's unassigned code points
                  are drawn too and stay unchanged).
"""

import sys
import importlib.util
from pathlib import Path
import random

_fresh_spec = importlib.util.spec_from_file_location("bench_fresh", Path(__file__).resolve().parent / "fresh.py")
fresh = importlib.util.module_from_spec(_fresh_spec)
sys.dont_write_bytecode = True  # loading fresh.py must leave no __pycache__ in the tree
_fresh_spec.loader.exec_module(fresh)

POOLS = {
    # ASCII prose-like text: exercises the ASCII fast path.
    "ascii": ["the ", "quick ", "brown ", "fox ", "jumps ", "over ", "lazy ", "dog ", "0123 ", "\n"],
    # Latin with precomposed and decomposed accents (French, German, Vietnamese, Polish).
    "latin": ["café ", "cafe\u0301 ", "Straße ", "naïve ", "Việt ", "Vie\u0323\u0302t ", "Łódź ",
              "ÅNGSTRÖM ", "A\u030a ", "élan ", "Ωmega ", "ﬁne "],
    # Many scripts, combining runs, Hangul, CJK, fullwidth, compatibility forms and emoji.
    "mixed": ["Ελληνικά ", "Кириллица ", "العربية ", "हिन्दी ", "한국어 ", "\u1100\u1161\u11a8 ",
              "漢字 ", "ＡＢＣ１２３ ", "ﬃ ", "①②③ ", "\U0001f642 ", "\U0001f469\u200d\U0001f4bb ",
              "a\u0301\u0323\u0315 ", "٠١٢٣ ", "Ⅻ ", "½ ", "ﷺ ", "ǅ "],
}

# Combining marks of classes 230, 220, 232 and 202 (all two UTF-8 bytes), cycled.
MARKS = "\u0301\u0323\u0315\u0327"


# --scripts: (first, last) scalar of each block.
SCRIPT_BLOCKS = {"cjk": (0x4E00, 0x9FFF), "fullwidth": (0xFF01, 0xFF5E), "math_alnum": (0x1D400, 0x1D7FF)}


def write_scripts(out: Path, size: int) -> None:
    fresh.new_dir(out)
    for name, (first, last) in SCRIPT_BLOCKS.items():
        rng = random.Random(20261221)
        parts, length = [], 0
        while length < size:
            piece = chr(rng.randint(first, last))
            parts.append(piece)
            length += len(piece.encode())
        (out / f"{name}.txt").write_bytes("".join(parts).encode())


def write(out: Path, size: int) -> None:
    fresh.new_dir(out)
    for name, pool in POOLS.items():
        rng = random.Random(20261220)
        parts, length = [], 0
        while length < size:
            piece = rng.choice(pool)
            parts.append(piece)
            length += len(piece.encode())
        (out / f"{name}.txt").write_bytes("".join(parts).encode())
    (out / "worst_fdfa.txt").write_bytes(("\ufdfa" * (size // 3)).encode())
    marks = "a" + (MARKS * ((size - 1) // (2 * len(MARKS))))
    (out / "marks.txt").write_bytes(marks.encode())


if __name__ == "__main__":
    args = sys.argv[1:]
    writer = write
    if args[:1] == ["--scripts"]:
        writer, args = write_scripts, args[1:]
    writer(Path(args[0]), int(args[1]) if len(args) > 1 else 1 << 20)
