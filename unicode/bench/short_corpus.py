"""Write deterministic short-input corpora (UTF-8) for the latency benchmark.

Usage: python3 -I short_corpus.py OUTDIR [ITEMS]

Writes OUTDIR/{ascii,names,marks,mixed}.txt, ITEMS items each (default 256), one item per line.
Items look like personal names and typical form fields: from a few bytes to a few hundred bytes
(each item is built up from pieces until it reaches a target length drawn from TARGETS). Fixed
seed and fixed pools, so the files are identical on every run with the same Python version.
The pieces are synthetic: common given and family names from many languages combined at random
and invented street, place and note words. They name no real person and hold no real data.

  ascii  ASCII only: names, e-mail style handles, street lines, phone-style digits, notes.
  names  multilingual names, precomposed (NFC) where a precomposed form exists: Latin with
         diacritics, Greek, Cyrillic, Arabic, Hebrew, Devanagari, Hangul, Han, Kana, Thai.
  marks  the same kind of names written with combining marks: decomposed Latin (NFD),
         Vietnamese with stacked marks, marks of several classes out of canonical order,
         Hebrew points, Arabic harakat, Devanagari nukta and virama.
  mixed  names and fields mixed with compatibility forms (fullwidth, ligatures, circled and
         superscript digits, Roman numerals, U+FDFA), emoji sequences, Hangul jamo and ASCII.
"""

import random
import sys
import importlib.util
from pathlib import Path

_fresh_spec = importlib.util.spec_from_file_location("bench_fresh", Path(__file__).resolve().parent / "fresh.py")
fresh = importlib.util.module_from_spec(_fresh_spec)
sys.dont_write_bytecode = True  # loading fresh.py must leave no __pycache__ in the tree
_fresh_spec.loader.exec_module(fresh)

SEED = 20261220
TARGETS = [3, 6, 10, 16, 24, 32, 48, 64, 96, 128, 192, 256, 384]

POOLS = {
    "ascii": ["Ana", "Lopez", "John", "Smith", "Maria", "Chen", "Omar", "Patel", "Lena", "Novak",
              "ana.lopez@example.org", "j.smith+forms@example.net", "221 Elm Street", "Apt 4B",
              "Springfield", "555-0142", "+1 555 0100", "PO Box 17", "Suite 300", "ZIP 02134",
              "please call after 5pm", "n/a", "Dr.", "Jr.", "O'Neil", "St. Clair-Jones", "#42"],
    "names": ["José", "García", "Zoë", "Brontë", "Nguyễn", "Thị", "Minh", "Łukasz", "Żółć",
              "Søren", "Kierkegård", "François", "Müller", "Dvořák", "İlkay", "Gündoğan", "Ångström",
              "Αλέξανδρος", "Παπαδόπουλος", "Ангелина", "Петрова", "Іван", "محمد", "عبد الله",
              "יעל", "כהן", "प्रिया", "शर्मा", "김민준", "이서연", "山田", "太郎", "王", "秀英",
              "さくら", "タナカ", "สมชาย", "Ðorđe", "Þóra", "Siân", "Seán", "Ó Briain"],
    "marks": ["Jose\u0301", "Garci\u0301a", "Zoe\u0308", "Nguye\u0302\u0303n", "Thi\u0323",
              "Vie\u0323\u0302t", "Tra\u0300n", "Ho\u031b\u0300ng", "Dvor\u030ca\u0301k",
              "Mu\u0308ller", "A\u030angstro\u0308m", "Franc\u0327ois", "a\u0301\u0323\u0315",
              "o\u0315\u0301\u0323", "e\u0327\u0301\u0323\u0300", "\u05d9\u05b8\u05e2\u05b5\u05dc",
              "\u05e9\u05c1\u05b8\u05dc\u05d5\u05b9\u05dd", "\u0645\u064f\u062d\u064e\u0645\u0651\u064e\u062f",
              "\u0915\u093c\u093e\u0930", "\u0915\u094d\u0937", "\u1100\u1161\u11a8", "Ka\u0301roly"],
    "mixed": ["Ｔａｒｏ", "ＡＢＣ１２３", "ﬁona", "Ste\ufb00en", "①②③", "x²", "Ⅻ", "½", "ǅuro",
              "\ufdfa", "\U0001f642", "\U0001f469\u200d\U0001f4bb", "\U0001f1e8\U0001f1e6",
              "1\ufe0f\u20e3", "\u1100\u1161\u11a8", "한국어", "Straße", "ΣΟΦΙΑ", "İstanbul",
              "café", "cafe\u0301", "Ana Lopez", "ana@example.org", "㈱", "㍻", "\u00a0", "\u3000"],
}


def item(rng: random.Random, pool: list) -> str:
    target = rng.choice(TARGETS)
    parts, length = [], 0
    while length < target:
        piece = rng.choice(pool)
        parts.append(piece)
        length += len(piece.encode()) + 1
    return " ".join(parts)


def write(out: Path, count: int) -> None:
    fresh.new_dir(out)
    for name, pool in POOLS.items():
        rng = random.Random(f"{SEED}-{name}")
        items = [item(rng, pool) for _ in range(count)]
        assert all("\n" not in s and s for s in items)
        (out / f"{name}.txt").write_bytes(("\n".join(items) + "\n").encode())


if __name__ == "__main__":
    write(Path(sys.argv[1]), int(sys.argv[2]) if len(sys.argv) > 2 else 256)
