#!/usr/bin/env python3
"""Validates PDF files written by cascabel_pdf with independent readers.

    $PDF_PYTHON -I pdf/scripts/validate.py [--blank] [--meta KEY=VALUE ...] FILE.pdf [EXPECT_TEXT ...]

PDF_PYTHON is any Python that has pdfminer.six and pypdfium2 (nothing here installs them).

Three readers, each optional (a missing one is reported as `not available`, never as a pass):
  1. pdfminer.six in strict mode (`pdfminer.settings.STRICT = True`): reads the
     cross-reference table and every object, and extracts the text of every page;
  2. PDFium through pypdfium2 (the engine of the Chromium browser): opens the file, counts the
     pages, extracts each page's text and renders each page to a bitmap, which must have ink
     (unless --blank: a document of blank pages);
  3. this script's own structural reading (no third-party code): every xref offset points at
     `N 0 obj`, `startxref` points at `xref`, and every stream's /Length is its byte count.
Every EXPECT_TEXT must occur in the text both readers extract (whitespace-normalised), and
every --meta KEY=VALUE (KEY one of Title, Author, Subject, Keywords, Creator, CreationDate)
must be what both readers decode from the information dictionary.
Prints one line per reader and exits 1 on any failure.
"""
import re
import sys


def structural(data):
    m = re.search(rb"startxref\n(\d+)\n%%EOF\n$", data)
    assert m, "no startxref/%%EOF trailer at the end"
    xref = int(m.group(1))
    assert data[xref:xref + 5] == b"xref\n", "startxref does not point at xref"
    head = re.match(rb"xref\n0 (\d+)\n", data[xref:])
    size = int(head.group(1))
    pos = xref + head.end()
    entries = [data[pos + 20 * i: pos + 20 * (i + 1)] for i in range(size)]
    assert entries[0] == b"0000000000 65535 f\r\n", "bad free entry"
    for n, e in enumerate(entries[1:], start=1):
        assert re.fullmatch(rb"\d{10} 00000 n\r\n", e), f"entry {n} is not 20 bytes of the right form"
        off = int(e[:10])
        assert data[off:].startswith(b"%d 0 obj\n" % n), f"xref entry {n} does not point at object {n}"
    streams = 0
    for m in re.finditer(rb"<< /Length (\d+) >>\nstream\n", data):
        length = int(m.group(1))
        end = m.end() + length
        assert data[end:end + 11] == b"\nendstream\n", "a /Length does not match its stream"
        streams += 1
    return f"{size - 1} objects, {streams} streams, every offset and length exact"


def decode_pdf_string(v):
    """A text string as pdfminer returns it: UTF-16BE with a byte-order mark, or PDFDocEncoding
    (Latin-1 is the same for the ASCII this writer puts in dates)."""
    if isinstance(v, bytes):
        return v[2:].decode("utf-16-be") if v.startswith(b"\xfe\xff") else v.decode("latin-1")
    return str(v)


def norm(s):
    return " ".join(s.split())


def with_pdfminer(path):
    from pdfminer.pdfparser import PDFParser
    from pdfminer.pdfdocument import PDFDocument
    from pdfminer.pdfpage import PDFPage
    from pdfminer.high_level import extract_text
    import pdfminer
    import pdfminer.settings
    pdfminer.settings.STRICT = True
    with open(path, "rb") as f:
        doc = PDFDocument(PDFParser(f))
        pages = list(PDFPage.create_pages(doc))
        info = doc.info[0] if doc.info else {}
        from pdfminer.pdftypes import resolve1
        meta = {k: decode_pdf_string(resolve1(v)) for k, v in info.items()}
    text = extract_text(path)
    return f"pdfminer.six {pdfminer.__version__} (strict): {len(pages)} pages", norm(text), meta


def with_pdfium(path):
    import pypdfium2 as pdfium
    pdf = pdfium.PdfDocument(path)
    texts, inked = [], 0
    for i in range(len(pdf)):
        page = pdf[i]
        texts.append(page.get_textpage().get_text_range())
        img = page.render(scale=0.5).to_pil().convert("L")
        lo, hi = img.getextrema()
        inked += 1 if lo < 128 else 0
    meta = pdf.get_metadata_dict()
    version = pdf.get_version()
    return (f"PDFium {pdfium.PDFIUM_INFO} via pypdfium2: version {version}, {len(pdf)} pages, {inked} with ink",
            norm(" ".join(texts)), meta, len(pdf), inked)


def main():
    args = sys.argv[1:]
    blank = args[:1] == ["--blank"]
    if blank:
        args = args[1:]
    want = {}
    while args[:1] == ["--meta"]:
        key, _, value = args[1].partition("=")
        want[key] = value
        args = args[2:]
    path, expect = args[0], args[1:]
    data = open(path, "rb").read()
    failed = False
    try:
        print("structure:", structural(data))
    except AssertionError as e:
        print("structure: FAIL", e)
        failed = True
    for name, fn in (("pdfminer", with_pdfminer), ("pdfium", with_pdfium)):
        try:
            r = fn(path)
        except ImportError as e:
            print(f"{name}: not available ({e})")
            continue
        except Exception as e:  # any reader error is a failure
            print(f"{name}: FAIL {type(e).__name__}: {e}")
            failed = True
            continue
        missing = [t for t in expect if norm(t) not in r[1]]
        for key, value in want.items():
            got = r[2].get(key)
            if got != value:
                missing.append(f"{key} {value!r} (read {got!r})")
        if name == "pdfium" and r[4] != r[3] and not blank:
            missing.append(f"ink on every page ({r[4]} of {r[3]})")
        found = f"; {len(expect)} expected texts found" + (f", metadata {sorted(want)} as expected" if want else "")
        print(f"{name}: {r[0]}" + (f"; MISSING {missing}" if missing else found))
        failed = failed or bool(missing)
    sys.exit(1 if failed else 0)


main()
