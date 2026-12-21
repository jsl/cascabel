"""Compare every valid scalar and mixed strings with CPython.

This differential test shares CPython's unicodedata with generate.py, so it checks the Rattle
code and table format, not the data source. tests/ucd.py is the independent reference test.
"""

import io
import random
import subprocess
import sys
import unicodedata as u

# Synthetic multilingual names, emoji sequences and numeric characters. Each is also tried in
# its NFD form, so precomposed and decomposed accents are both covered.
SAMPLES = [
    "José", "Zoë", "Ελένη", "Владимир", "محمد", "李小龍", "Nguyễn Thị Minh Khai", "Søren Kierkegaard",
    "Dvořák", "Ἀριστοτέλης", "שלום", "ภาษาไทย", "김민준", "Ǆemal", "ﬁnance", "Ⅻ ½ ² ① 三 〇",
    "٠١٢٣٤٥٦٧٨٩ ۰۱۲ ０１２３ १२३ ๑๒๓", "🙂 👩\u200d💻 1\ufe0f\u20e3 🇪🇨 👍🏽",
]


def cases():
    yield ""
    yield "abcXYZ09"
    yield "Straße K ﬃ Σς İ"
    yield "ＡＢＣ－"
    yield "A\u030a\u0301"
    yield "a\u0301\u0323\u0315"
    yield "\u0301\u0315\u0323A"
    yield "\u1100\u1161\u11a8"
    for sample in SAMPLES:
        yield sample
        yield u.normalize("NFD", sample)
    marks = []
    for cp in range(0x110000):
        ch = chr(cp)
        if u.combining(ch):
            marks.append(ch)
        decomp = u.decomposition(ch)
        if decomp and not decomp.startswith("<"):
            yield "".join(chr(int(x, 16)) for x in decomp.split())
        if 0xAC00 <= cp <= 0xD7A3:
            yield u.normalize("NFD", ch)
    yield "".join(marks * 8)
    yield "a" + "\u0315\u0301\u0323" * 10000
    rng = random.Random(1219)
    starts = "AÅῒKख가각︷ẞｘ"
    for _ in range(4096):
        yield rng.choice(starts) + "".join(rng.choices(marks, k=8)) + rng.choice(starts)


def consume(stream, text):
    expected = u.normalize("NFKC", text)
    for transform in [expected, expected.casefold(), u.normalize("NFC", text)]:
        value = transform.encode()
        length = stream.read(4)
        if length != len(value).to_bytes(4, "big") or stream.read(len(value)) != value:
            raise ValueError(f"normalization mismatch for {ascii(text)[:100]}")


def digit(value):
    return bytes([255 if value is None else value])


samples = list(cases())
result = subprocess.run(
    [sys.argv[1]],
    input="\0".join(samples).encode(),
    stdout=subprocess.PIPE,
    check=True,
    timeout=600,
)
stream = io.BytesIO(result.stdout)
count = digits = 0
for cp in range(0x110000):
    if 0xD800 <= cp <= 0xDFFF:
        continue
    ch = chr(cp)
    count += 1
    value = u.decimal(ch, None)
    if (value is not None) != (u.category(ch) == "Nd"):
        raise ValueError(f"CPython decimal and Nd disagree at U+{cp:04X}")
    digits += value is not None
    if stream.read(1) != digit(value):
        raise ValueError(f"decimal digit mismatch at U+{cp:04X}")
    flags = int(u.category(ch).startswith("C")) + 2 * ch.isspace()
    if stream.read(1) != bytes([flags]):
        raise ValueError(f"category mismatch at {cp}")
    if stream.read(1) != digit(cp - 48 if 48 <= cp <= 57 else None):
        raise ValueError(f"ASCII digit mismatch at U+{cp:04X}")
    consume(stream, ch)
for sample in samples:
    consume(stream, sample)
if stream.read(1):
    raise ValueError("unexpected output")
print(
    f"Unicode {u.unidata_version}: {count} scalars ({digits} with a decimal digit value) "
    f"and {len(samples)} strings matched for NFC, NFKC and NFKC+casefold"
)
