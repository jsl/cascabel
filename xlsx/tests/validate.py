#!/usr/bin/env python3
"""Validates the workbooks `xlsx_check --write DIR` and `xlsx_lists_check --write DIR` write,
with readers that are not ours.

    python3 xlsx/tests/validate.py DIR

Always: Python's standard library. `zipfile` opens each file, checks every entry's CRC-32
(`testzip`) and that every entry is stored; `xml.etree.ElementTree` parses every part; the
sheet XML is then read back cell by cell and compared with what the self-check wrote.

When `openpyxl` can be imported (it is not installed by this script; run the script with an
interpreter that already has it), the files are also loaded with openpyxl and the typed
values compared: text exactly, integers, decimals as `Decimal(str(value))`, dates, booleans,
the frozen pane, the column widths and the number formats.

Prints one line per check and `validate: N checks, M failed`; exits 1 when any failed.
"""

import datetime
import decimal
import os
import sys
import xml.etree.ElementTree as ET
import zipfile

NS = {"m": "http://schemas.openxmlformats.org/spreadsheetml/2006/main"}
passed = 0
failed = 0


def check(ok, what):
    global passed, failed
    if ok:
        passed += 1
    else:
        failed += 1
        print("FAIL", what)


SAMPLE_TEXT = "  tabs\tand\nlines\r\n 'quotes' \"too\" _x0041_ \u00e9\U0001F600"
SAMPLE = [
    ["Client", "Hours", "Amount", "Issued", "Paid"],
    ["Northwind & Co <draft>", 12, "1234.50", datetime.date(2026, 12, 19), True],
    ['=HYPERLINK("http://example.invalid")', -7, "-0.5", datetime.date(1900, 3, 1), False],
    [SAMPLE_TEXT, None, "9999999999999.99", None, None],
    ["+1 555", 999999999999999, "7", datetime.date(9999, 12, 31), True],
]


# edge.xlsx, third sheet "Escapes": a header that looks like an escape and text XML cannot
# carry (written as ST_Xstring escapes by the library); must read back exactly.
ESCAPE_HEADER = "_x0041_hdr"
ESCAPE_TEXTS = ["esc \x1b[31m red", "nul \x00 bell \x07", "ff \x0c vt \x0b us \x1f", "\ufffe and \uffff", "_x001B_ literal"]


def unescape_xstring(s):
    """ST_Xstring: `_xHHHH_` is the character U+HHHH (what a spreadsheet reader does)."""
    out = []
    i = 0
    while i < len(s):
        if s[i] == "_" and i + 7 <= len(s) and s[i + 1] == "x" and s[i + 6] == "_" and all(
            ch in "0123456789abcdefABCDEF" for ch in s[i + 2:i + 6]
        ):
            out.append(chr(int(s[i + 2:i + 6], 16)))
            i += 7
        else:
            out.append(s[i])
            i += 1
    return "".join(out)


def stdlib_checks(path):
    with zipfile.ZipFile(path) as z:
        check(z.testzip() is None, f"{path}: every CRC-32 matches (zipfile.testzip)")
        infos = z.infolist()
        check(all(i.compress_type == zipfile.ZIP_STORED for i in infos), f"{path}: every entry stored")
        names = [i.filename for i in infos]
        check(names[:5] == ["[Content_Types].xml", "_rels/.rels", "xl/workbook.xml", "xl/_rels/workbook.xml.rels",
                            "xl/styles.xml"], f"{path}: parts in order")
        parts = {}
        for n in names:
            data = z.read(n)
            try:
                parts[n] = ET.fromstring(data)
                check(True, f"{path}: {n} parses")
            except ET.ParseError as e:
                check(False, f"{path}: {n} parses ({e})")
            check(b"<f>" not in data and b"<f " not in data, f"{path}: {n} has no formula element")
        return parts


def sheet_cells(root):
    """{ref: (type, style, text)} from a worksheet element."""
    cells = {}
    for c in root.iter("{%s}c" % NS["m"]):
        t = c.get("t", "n")
        if t == "inlineStr":
            node = c.find("m:is/m:t", NS)
            value = unescape_xstring(node.text or "")
        else:
            value = c.find("m:v", NS).text
        cells[c.get("r")] = (t, c.get("s", "0"), value)
    return cells


def check_sample_xml(path, parts):
    wb = parts["xl/workbook.xml"]
    sheets = wb.findall("m:sheets/m:sheet", NS)
    check(sheets[0].get("name") == "Invoices", f"{path}: first sheet name")
    cells = sheet_cells(parts["xl/worksheets/sheet1.xml"])
    letters = "ABCDE"
    for r, row in enumerate(SAMPLE):
        for k, want in enumerate(row):
            ref = f"{letters[k]}{r + 1}"
            got = cells.get(ref)
            if want is None:
                check(got is None, f"{path}: {ref} empty")
            elif isinstance(want, bool):
                check(got is not None and got[0] == "b" and got[2] == ("1" if want else "0"), f"{path}: {ref} boolean")
            elif isinstance(want, int):
                check(got is not None and got[0] == "n" and got[2] == str(want), f"{path}: {ref} integer {want}")
            elif isinstance(want, datetime.date):
                serial = (want - datetime.date(1899, 12, 30)).days
                check(got is not None and got[1] == "2" and got[2] == str(serial), f"{path}: {ref} date serial {serial}")
            elif r > 0 and k == 2:
                check(got is not None and got[2] == want and got[1] == "6", f"{path}: {ref} decimal text {want}")
            else:
                check(got is not None and got[0] == "inlineStr" and got[2] == want, f"{path}: {ref} text {want!r}")
    check(cells["A3"][1] == "3" and cells["A5"][1] == "3" and cells["A2"][1] == "0",
          f"{path}: formula-like text has the quote-prefix style, other text not")
    pane = parts["xl/worksheets/sheet1.xml"].find("m:sheetViews/m:sheetView/m:pane", NS)
    check(pane is not None and pane.get("state") == "frozen" and pane.get("ySplit") == "1", f"{path}: frozen header")
    styles = parts["xl/styles.xml"]
    fmts = {f.get("numFmtId"): f.get("formatCode") for f in styles.findall("m:numFmts/m:numFmt", NS)}
    xfs = styles.findall("m:cellXfs/m:xf", NS)
    check(fmts.get(xfs[2].get("numFmtId")) == "yyyy-mm-dd", f"{path}: style 2 is the date format")
    check(fmts.get(xfs[6].get("numFmtId")) == "0.00", f"{path}: style 6 is two decimal places")
    check(xfs[3].get("quotePrefix") == "1", f"{path}: style 3 is quote-prefixed")


def check_escapes_xml(path, parts):
    names = [x.get("name") for x in parts["xl/workbook.xml"].findall("m:sheets/m:sheet", NS)]
    check(names == ["Wide", "Empty", "Escapes"], f"{path}: sheet names {names}")
    cells = sheet_cells(parts["xl/worksheets/sheet3.xml"])
    check(cells.get("A1", (None, None, None))[2] == ESCAPE_HEADER, f"{path}: protected header reads back as {ESCAPE_HEADER!r}")
    for r, want in enumerate(ESCAPE_TEXTS):
        got = cells.get(f"A{r + 2}")
        check(got is not None and got[0] == "inlineStr" and got[2] == want, f"{path}: A{r + 2} reads back as {want!r}")


def check_notes_xml(path, parts):
    cells = sheet_cells(parts["xl/worksheets/sheet1.xml"])
    titles = [v[2] for k, v in cells.items() if k.startswith("B") and k != "B1"]
    esc = [t for t in titles if t.startswith("esc ")]
    check(len(esc) == 5 and all(t.startswith("esc \x1b[31m ") and t.endswith(" \x0c") for t in esc),
          f"{path}: the five titles with ESC and form feed read back exactly")


def openpyxl_checks(path, openpyxl):
    wb = openpyxl.load_workbook(path)
    if os.path.basename(path) == "sample.xlsx":
        ws = wb["Invoices"]
        check(ws.freeze_panes == "A2", f"openpyxl {path}: freeze_panes A2")
        check(ws.column_dimensions["A"].width == 24 and ws.column_dimensions["C"].width == 14, f"openpyxl {path}: widths")
        for r, row in enumerate(SAMPLE):
            for k, want in enumerate(row):
                cell = ws.cell(row=r + 1, column=k + 1)
                got = cell.value
                if isinstance(want, datetime.date):
                    ok = isinstance(got, datetime.datetime) and got.date() == want and cell.number_format == "yyyy-mm-dd"
                elif r > 0 and k == 2:
                    ok = isinstance(got, (int, float)) and decimal.Decimal(repr(got)) == decimal.Decimal(want)
                    ok = ok and cell.number_format == "0.00"
                elif isinstance(want, bool):
                    ok = got is want
                elif isinstance(got, str):
                    # openpyxl 3.1 does not apply the ST_Xstring unescape to cell text (Excel
                    # does), so a protected `_x005F_x0041_` comes back raw: unescape it here.
                    ok = unescape_xstring(got) == want
                else:
                    ok = got == want
                check(ok, f"openpyxl {path}: {cell.coordinate} = {got!r}, want {want!r}")
        check(ws.cell(row=3, column=1).data_type == "s", f"openpyxl {path}: formula-like text is a string, not a formula")
        check(ws.cell(row=3, column=1).quotePrefix if hasattr(ws.cell(row=3, column=1), "quotePrefix")
              else ws.cell(row=3, column=1).style_array.quotePrefix == 1, f"openpyxl {path}: quote prefix")
        check(ws.max_row == 5 and ws.max_column == 5, f"openpyxl {path}: 5 x 5 used range")
    elif os.path.basename(path) == "two.xlsx":
        check(wb.sheetnames == ["Invoices", "Summary 'Q4' & <more>"], f"openpyxl {path}: sheet names")
        ws = wb["Summary 'Q4' & <more>"]
        check(ws.max_row == 301 and ws.cell(row=301, column=1).value == "row 299"
              and ws.cell(row=301, column=2).value == 299 * 299, f"openpyxl {path}: 300 data rows")
    elif os.path.basename(path) == "hours.xlsx":
        ws = wb["Hours"]
        check([c.value for c in ws[1]] == ["Project", "Day", "Hours", "Rate", "Billable"], f"openpyxl {path}: header")
        check(decimal.Decimal(repr(ws["C5"].value)) == decimal.Decimal("12.33") and ws["C5"].number_format == "0.00",
              f"openpyxl {path}: C5 = 12.33 shown with two places")
        check(ws["A4"].value == "=SUM(A1:A9) internal" and ws["A4"].data_type == "s", f"openpyxl {path}: A4 is text")
        check(ws["B2"].value == datetime.datetime(2026, 12, 14), f"openpyxl {path}: B2 is 2026-12-14")
    elif os.path.basename(path) == "notes.xlsx":
        ws = wb["notes"]
        header = [ws.cell(row=1, column=k).value for k in range(1, 9)]
        check(header == ["id", "title", "priority", "pinned", "status", "created_day", "due_day", "author"],
              f"openpyxl {path}: header {header}")
        check(ws.max_row == 251, f"openpyxl {path}: 250 data rows")
        titles = [ws.cell(row=r, column=2).value for r in range(2, 252)]
        check(all(isinstance(t, str) for t in titles) and any(t.startswith("=HYPERLINK") for t in titles),
              f"openpyxl {path}: formula-like titles are strings")
        check(all(ws.cell(row=r, column=2).data_type == "s" for r in range(2, 252)), f"openpyxl {path}: no formula cell")
        check(ws.cell(row=2, column=4).value is False and isinstance(ws.cell(row=2, column=3).value, int),
              f"openpyxl {path}: pinned is boolean, priority is a number")
        check(ws.cell(row=2, column=7).value is None, f"openpyxl {path}: a null due_day is an empty cell")
        esc = [unescape_xstring(t) for t in titles if t.startswith("esc ")]
        check(len(esc) == 5 and all("\x1b[31m" in t for t in esc), f"openpyxl {path}: titles with ESC read back")
    elif os.path.basename(path) == "edge.xlsx":
        ws = wb["Wide"]
        check(ws.max_column == 30 and ws.cell(row=1, column=30).value == "c29" and ws.cell(row=2, column=30).value == 29,
              f"openpyxl {path}: 30 columns, AD2 = 29")
        check(ws["AD1"].value == "c29", f"openpyxl {path}: AD1 is the 30th column")
        e = wb["Empty"]
        check(e.max_row == 1 and e["A1"].value == "When", f"openpyxl {path}: header-only sheet")
        x = wb["Escapes"]
        # openpyxl does not apply the ST_Xstring unescape (Excel does): unescape here.
        check(unescape_xstring(x["A1"].value) == ESCAPE_HEADER, f"openpyxl {path}: protected header")
        for r, want in enumerate(ESCAPE_TEXTS):
            got = x.cell(row=r + 2, column=1).value
            check(isinstance(got, str) and unescape_xstring(got) == want, f"openpyxl {path}: A{r + 2} = {got!r}")


def main():
    d = sys.argv[1]
    files = ["sample.xlsx", "two.xlsx", "edge.xlsx"]
    for extra in ["notes.xlsx", "hours.xlsx"]:
        if os.path.exists(os.path.join(d, extra)):
            files.append(extra)
    for f in files:
        p = os.path.join(d, f)
        parts = stdlib_checks(p)
        if f == "sample.xlsx":
            check_sample_xml(p, parts)
        elif f == "edge.xlsx":
            check_escapes_xml(p, parts)
        elif f == "notes.xlsx":
            check_notes_xml(p, parts)
    try:
        import openpyxl  # noqa: F401
    except ImportError:
        openpyxl = None
        print("validate: openpyxl not importable here; standard-library checks only")
    if openpyxl is not None:
        print(f"validate: openpyxl {openpyxl.__version__}")
        for f in files:
            openpyxl_checks(os.path.join(d, f), openpyxl)
    print(f"validate: {passed + failed} checks, {failed} failed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
