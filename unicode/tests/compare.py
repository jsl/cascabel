"""Compare every valid scalar and mixed strings with CPython."""

import io
import random
import subprocess
import sys
import unicodedata as u


def cases():
    yield ""
    yield "abcXYZ09"
    yield "Straße K ﬃ Σς İ"
    yield "ＡＢＣ－"
    yield "A\u030a\u0301"
    yield "a\u0301\u0323\u0315"
    yield "\u0301\u0315\u0323A"
    yield "\u1100\u1161\u11a8"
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
    rng = random.Random(1219)
    starts = "AÅῒKख가각︷ẞｘ"
    for _ in range(4096):
        yield rng.choice(starts) + "".join(rng.choices(marks, k=8)) + rng.choice(starts)


def consume(stream, text):
    expected = u.normalize("NFKC", text)
    for transform in [expected, expected.casefold()]:
        value = transform.encode()
        length = stream.read(4)
        if length != len(value).to_bytes(4, "big") or stream.read(len(value)) != value:
            raise ValueError(f"normalization mismatch for {ascii(text)[:100]}")


samples = list(cases())
result = subprocess.run(
    [sys.argv[1]],
    input="\0".join(samples).encode(),
    stdout=subprocess.PIPE,
    check=True,
    timeout=120,
)
stream = io.BytesIO(result.stdout)
count = 0
for cp in range(0x110000):
    if 0xD800 <= cp <= 0xDFFF:
        continue
    ch = chr(cp)
    count += 1
    flags = int(u.category(ch).startswith("C")) + 2 * ch.isspace()
    if stream.read(1) != bytes([flags]):
        raise ValueError(f"category mismatch at {cp}")
    consume(stream, ch)
for sample in samples:
    consume(stream, sample)
if stream.read(1):
    raise ValueError("unexpected output")
print(
    f"Unicode {u.unidata_version}: {count} scalars and {len(samples)} strings matched"
)
