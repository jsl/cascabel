#!/usr/bin/env python3
"""Independent RFC 9110 (§§ 8.3, 12.4.2, 12.5.1) table oracle for shed_media_type.

Written independently in Python from RFC 9110 and the documented parameter subset in
USAGE.md. Runs both a curated vector table (exact, wildcards, q thousandths, q=0 exclusion,
Django/Phoenix contrasts, absent vs empty, duplicates, Content-Type vs Accept, bounds,
negative syntax/parameter cases) and seeded randomized negotiation vectors against the
compiled `media_type_check --batch` binary.
"""
import os
import random
import re
import subprocess
import sys

MAX_HEADER_BYTES = 4096
MAX_TOKEN_BYTES = 127
MAX_PARAM_VALUE_BYTES = 256
MAX_RANGES = 64
MAX_OFFERS = 64

TCHAR_RE = re.compile(r"^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$")
QVALUE_RE = re.compile(r"^(?:0(?:\.[0-9]{0,3})?|1(?:\.0{0,3})?)$")


def is_ows(ch: str) -> bool:
    return ch in (" ", "\t")


def strip_ows(s: str) -> str:
    i, j = 0, len(s)
    while i < j and is_ows(s[i]):
        i += 1
    while j > i and is_ows(s[j - 1]):
        j -= 1
    return s[i:j]


def parse_qvalue_oracle(raw: str):
    if not QVALUE_RE.match(raw):
        return None
    if raw[0] == "1":
        return 1000
    if len(raw) <= 2:
        return 0
    frac = raw[2:]
    return int(frac.ljust(3, "0"))


def parse_param_value_oracle(s: str, start: int):
    """Parse token or RFC 9110 § 5.6.4 quoted-string starting at s[start]."""
    n = len(s)
    if start >= n:
        return None
    if s[start] == '"':
        out = []
        i = start + 1
        while i < n:
            ch = s[i]
            if ch == '"':
                if not out:
                    return None
                return "".join(out), i + 1
            if ch == "\\":
                if i + 1 >= n:
                    return None
                esc = s[i + 1]
                o = ord(esc)
                if not (o == 9 or 32 <= o <= 126):
                    return None
                out.append(esc)
                i += 2
            else:
                o = ord(ch)
                if not (o in (9, 32, 33) or (35 <= o <= 91) or (93 <= o <= 126)):
                    return None
                out.append(ch)
                i += 1
            if len(out) > MAX_PARAM_VALUE_BYTES:
                return None
        return None
    else:
        i = start
        while i < n and not is_ows(s[i]) and s[i] != ";":
            i += 1
        val = s[start:i]
        if not val or len(val) > MAX_PARAM_VALUE_BYTES or not TCHAR_RE.match(val):
            return None
        return val, i


def oracle_content_type(header):
    if header is None:
        return "ABSENT"
    if len(header.encode("latin1")) > MAX_HEADER_BYTES:
        return "ERR:media_type.input_too_long"
    s = strip_ows(header)
    if not s:
        return "ERR:media_type.empty_input"
    semi = s.find(";")
    essence = strip_ows(s[:semi] if semi != -1 else s)
    slash = essence.find("/")
    if slash == -1:
        return "ERR:media_type.malformed_media_type"
    t, sub = essence[:slash], essence[slash + 1 :]
    if not (1 <= len(t) <= MAX_TOKEN_BYTES and TCHAR_RE.match(t)):
        return "ERR:media_type.malformed_media_type"
    if not (1 <= len(sub) <= MAX_TOKEN_BYTES and TCHAR_RE.match(sub)):
        return "ERR:media_type.malformed_media_type"
    t_l, sub_l = t.lower(), sub.lower()
    if t_l == "*" or sub_l == "*":
        return "ERR:media_type.wildcard_not_allowed"

    charset = None
    boundary = None
    pos = semi if semi != -1 else len(s)
    n = len(s)
    while pos < n:
        pos += 1  # skip ';'
        while pos < n and is_ows(s[pos]):
            pos += 1
        if pos >= n:
            return "ERR:media_type.malformed_parameter"
        eq = s.find("=", pos)
        if eq == -1:
            return "ERR:media_type.malformed_parameter"
        name = s[pos:eq]
        if not (1 <= len(name) <= MAX_TOKEN_BYTES and TCHAR_RE.match(name)):
            return "ERR:media_type.malformed_parameter"
        parsed = parse_param_value_oracle(s, eq + 1)
        if parsed is None:
            return "ERR:media_type.malformed_parameter"
        val, next_pos = parsed
        while next_pos < n and is_ows(s[next_pos]):
            next_pos += 1
        if next_pos < n and s[next_pos] != ";":
            return "ERR:media_type.malformed_parameter"
        name_l = name.lower()
        if name_l == "charset":
            if charset is not None:
                return "ERR:media_type.duplicate_parameter"
            charset = val
        elif name_l == "boundary":
            if boundary is not None:
                return "ERR:media_type.duplicate_parameter"
            boundary = val
        else:
            return "ERR:media_type.unsupported_parameter"
        pos = next_pos

    return f"OK:{t_l}/{sub_l}:{charset or '-'}:{boundary or '-'}"


def oracle_media_type(header: str):
    if len(header.encode("latin1")) > MAX_HEADER_BYTES:
        return "ERR:media_type.input_too_long"
    s = strip_ows(header)
    if not s:
        return "ERR:media_type.empty_input"
    slash = s.find("/")
    if slash == -1:
        return "ERR:media_type.malformed_media_type"
    t, sub = s[:slash], s[slash + 1 :]
    if not (1 <= len(t) <= MAX_TOKEN_BYTES and TCHAR_RE.match(t)):
        return "ERR:media_type.malformed_media_type"
    if not (1 <= len(sub) <= MAX_TOKEN_BYTES and TCHAR_RE.match(sub)):
        return "ERR:media_type.malformed_media_type"
    t_l, sub_l = t.lower(), sub.lower()
    if t_l == "*" or sub_l == "*":
        return "ERR:media_type.wildcard_not_allowed"
    return f"OK:{t_l}/{sub_l}"


def oracle_qvalue(raw: str):
    parsed = parse_qvalue_oracle(raw)
    if parsed is None:
        return "ERR:media_type.invalid_quality"
    return f"OK:{parsed}"


def split_commas_outside_quotes(s: str):
    """Split on ',' outside RFC 9110 § 5.6.4 quoted strings, respecting '\\' escapes."""
    parts = []
    start = 0
    in_quotes = False
    escaped = False
    for i, ch in enumerate(s):
        if in_quotes:
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == '"':
                in_quotes = False
        elif ch == '"':
            in_quotes = True
        elif ch == ",":
            parts.append(s[start:i])
            start = i + 1
    parts.append(s[start:])
    return parts


def oracle_parse_accept(header: str):
    if len(header.encode("latin1")) > MAX_HEADER_BYTES:
        return None, "media_type.input_too_long"
    ranges = []
    for raw_seg in split_commas_outside_quotes(header):
        seg = strip_ows(raw_seg)
        if not seg:
            continue
        if len(ranges) >= MAX_RANGES:
            return None, "media_type.too_many_ranges"
        semi = seg.find(";")
        rng = strip_ows(seg[:semi] if semi != -1 else seg)
        slash = rng.find("/")
        if slash == -1:
            return None, "media_type.malformed_media_range"
        t, sub = rng[:slash], rng[slash + 1 :]
        if not (1 <= len(t) <= MAX_TOKEN_BYTES and TCHAR_RE.match(t)):
            return None, "media_type.malformed_media_range"
        if not (1 <= len(sub) <= MAX_TOKEN_BYTES and TCHAR_RE.match(sub)):
            return None, "media_type.malformed_media_range"
        t_l, sub_l = t.lower(), sub.lower()
        if t_l == "*" and sub_l != "*":
            return None, "media_type.malformed_media_range"
        spec = 0 if t_l == "*" else (1 if sub_l == "*" else 2)

        q = 1000
        seen_q = False
        pos = semi if semi != -1 else len(seg)
        n = len(seg)
        while pos < n:
            pos += 1
            while pos < n and is_ows(seg[pos]):
                pos += 1
            if pos >= n:
                return None, "media_type.malformed_parameter"
            name_end = pos
            while name_end < n and seg[name_end] not in ("=", ";") and not is_ows(seg[name_end]):
                name_end += 1
            name = seg[pos:name_end]
            if not (1 <= len(name) <= MAX_TOKEN_BYTES and TCHAR_RE.match(name)):
                return None, "media_type.malformed_parameter"
            if name_end < n and seg[name_end] == "=":
                val_start = name_end + 1
                if val_start >= n:
                    return None, "media_type.malformed_parameter"
                if name.lower() == "q":
                    if seen_q:
                        return None, "media_type.duplicate_parameter"
                    next_semi = seg.find(";", val_start)
                    val_raw = strip_ows(seg[val_start : next_semi if next_semi != -1 else n])
                    parsed_q = parse_qvalue_oracle(val_raw)
                    if parsed_q is None:
                        return None, "media_type.invalid_quality"
                    q = parsed_q
                    seen_q = True
                    pos = next_semi if next_semi != -1 else n
                else:
                    parsed = parse_param_value_oracle(seg, val_start)
                    if parsed is None:
                        return None, "media_type.malformed_parameter"
                    _, next_pos = parsed
                    while next_pos < n and is_ows(seg[next_pos]):
                        next_pos += 1
                    if next_pos < n and seg[next_pos] != ";":
                        return None, "media_type.malformed_parameter"
                    return None, "media_type.unsupported_parameter"
            else:
                next_pos = name_end
                while next_pos < n and is_ows(seg[next_pos]):
                    next_pos += 1
                if next_pos < n and seg[next_pos] != ";":
                    return None, "media_type.malformed_parameter"
                if name.lower() == "q":
                    return None, "media_type.malformed_parameter"
                return None, "media_type.unsupported_parameter"
        ranges.append((spec, t_l, sub_l, q))
    return ranges, None


def oracle_select(header, offers):
    if len(offers) > MAX_OFFERS:
        return "ERR:media_type.too_many_offers"
    if header is None:
        if not offers:
            return "NO_OFFERS"
        return "SELECTED:0:1000"
    ranges, err = oracle_parse_accept(header)
    if err is not None:
        return f"ERR:{err}"
    if not offers:
        return "NO_OFFERS"

    best = None  # (q, spec, -idx, idx)
    for idx, off in enumerate(offers):
        ot, osub = off.lower().split("/")
        matching = []
        for spec, rt, rsub, rq in ranges:
            if spec == 0 or (spec == 1 and rt == ot) or (spec == 2 and rt == ot and rsub == osub):
                matching.append((spec, rq))
        if not matching:
            continue
        max_spec = max(s for s, _ in matching)
        at_max = [rq for s, rq in matching if s == max_spec]
        if 0 in at_max:
            continue  # explicitly excluded at winning specificity
        eff_q = max(at_max)
        cand = (eff_q, max_spec, -idx, idx)
        if best is None or cand > best:
            best = cand

    if best is None:
        return "NOT_ACCEPTABLE"
    return f"SELECTED:{best[3]}:{best[0]}"


def build_vectors():
    select_cases = [
        # Absent vs empty vs empty offers
        (None, ["text/html", "application/json"]),
        (None, []),
        ("", ["text/html", "application/json"]),
        ("   ", ["text/html"]),
        (", , \t ,", ["text/html"]),
        ("*/*", []),
        # Exact, type wildcard, */*, q thousandths
        ("application/json", ["text/html", "application/json"]),
        ("TEXT/HTML; Q=0.5, application/json; q=0.501", ["text/html", "application/json"]),
        ("text/html;q=0.001, application/json;q=0", ["text/html", "application/json"]),
        ("text/*;q=0.9, */*;q=0.1", ["application/json", "text/plain", "text/html"]),
        ("*/*;q=0.4", ["application/json", "text/html"]),
        # Critical RFC 9110 § 12.5.1 exclusions (Django & Phoenix failure cases)
        ("application/json;q=0, */*;q=1", ["application/json"]),
        ("*/*;q=1, application/json;q=0", ["application/json"]),
        ("application/json;q=0, */*;q=1", ["application/json", "text/html"]),
        ("text/html;q=0, text/*;q=0.9", ["text/html", "text/plain"]),
        ("text/*;q=0, */*;q=1", ["text/html", "text/plain", "application/json"]),
        ("text/html;q=0.8, text/*;q=0", ["text/plain", "text/html"]),
        ("text/html;q=0, application/json;q=1, */*;q=0.1", ["text/html", "application/json"]),
        ("*/*;q=0", ["text/html", "application/json"]),
        # Ties & specificity precedence
        ("application/json, */*", ["text/html", "application/json"]),
        ("text/*, */*", ["application/json", "text/plain"]),
        ("text/html;q=0.8, application/json;q=0.8", ["text/html", "application/json"]),
        ("text/html;q=0.8, application/json;q=0.8", ["application/json", "text/html"]),
        # Duplicates
        ("application/json;q=0.2, application/json;q=0.9", ["application/json"]),
        ("application/json;q=0.9, application/json;q=0", ["application/json"]),
        ("application/json;q=0, application/json;q=0.9", ["application/json"]),
        ("text/*;q=0, text/*;q=1, */*;q=1", ["text/html", "application/json"]),
        # Browser & Cascabel RPC
        ("text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8", ["text/html", "application/json"]),
        ("text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8", ["application/json"]),
        ("application/vnd.cascabel.record, application/json;q=0.5", ["application/json", "application/vnd.cascabel.record"]),
        ("application/vnd.cascabel.record;q=0, */*;q=1", ["application/vnd.cascabel.record", "application/json"]),
        # Negative / malformed / unsupported parameters / control bytes
        ("*/html", ["text/html"]),
        ("text", ["text/html"]),
        ("text / html", ["text/html"]),
        ("text/html\r\n", ["text/html"]),
        ("text/html\x00", ["text/html"]),
        ("text/html; level=1", ["text/html"]),
        ("application/json; charset=utf-8", ["application/json"]),
        ("text/html; q=0.5; ext=1", ["text/html"]),
        ("text/html; q=0.8; ext", ["text/html"]),
        ("text/html; ext; q=0.8", ["text/html"]),
        ("text/html; q", ["text/html"]),
        ("text/html; Q", ["text/html"]),
        ("text/html; q=; ext", ["text/html"]),
        ('text/html; profile="a;b"', ["text/html"]),
        ('text/html; foo="a,b"', ["text/html"]),
        ('text/html; foo="a,b", application/json', ["text/html", "application/json"]),
        ('text/html; foo="a,b"; q=0.5', ["text/html"]),
        ('text/html; foo="a\\",b"', ["text/html"]),
        ('text/html; foo="unterminated, application/json', ["text/html", "application/json"]),
        ("text/html; q=0.", ["text/html"]),
        ("text/html; q=1.", ["text/html"]),
        ("text/html; q=0.000", ["text/html"]),
        ("text/html; q=1.000", ["text/html"]),
        ("text/*foo", ["text/*foo", "text/html"]),
        ("a*b/c", ["a*b/c", "text/html"]),
        ("text/html; q=0.5; q=0.8", ["text/html"]),
        ("text/html; q=1.001", ["text/html"]),
        ("text/html; q=0.1234", ["text/html"]),
        ("text/html; q=.5", ["text/html"]),
        ("text/html; q = 0.5", ["text/html"]),
        ("text/html;", ["text/html"]),
        ("text/html" + " " * (MAX_HEADER_BYTES - len("text/html")), ["text/html"]),
        ("text/html" + " " * (MAX_HEADER_BYTES - len("text/html") + 1), ["text/html"]),
    ]

    # Seeded randomized negotiation cases
    rng = random.Random(20261219)
    pool = [
        "text/html",
        "text/plain",
        "text/csv",
        "application/json",
        "application/xml",
        "application/vnd.cascabel.record",
        "image/png",
    ]
    range_pool = pool + ["text/*", "application/*", "image/*", "*/*"]
    q_pool = ["", ";q=0", "; Q=0", ";q=0.0", ";q=0.001", ";q=0.25", ";q=0.5", ";q=0.8", ";q=1", ";q=1.000", "; Q=0.75"]
    for _ in range(500):
        n_ranges = rng.randint(0, 8)
        parts = []
        for _ in range(n_ranges):
            r = rng.choice(range_pool)
            if rng.random() < 0.25:
                r = r.upper()
            parts.append(r + rng.choice(q_pool))
        hdr = ", ".join(parts)
        n_off = rng.randint(0, 5)
        offs = rng.sample(pool, n_off)
        select_cases.append((hdr, offs))

    ct_cases = [
        None,
        "",
        "   ",
        "application/json",
        "Application/JSON; Charset=UTF-8",
        'application/x-www-form-urlencoded; charset="utf-8"',
        'multipart/form-data; boundary="---AbC123\\"x"',
        "multipart/form-data; boundary=----FormBoundary99; charset=utf-8",
        "Application/Vnd.Cascabel.Record; charset=binary",
        "*/*",
        "text/*",
        "text / plain",
        "application/json; version=2",
        "application/json; q=0.5",
        "text/plain; charset=utf-8; charset=ascii",
        "multipart/form-data; boundary=a; boundary=b",
        "application/json;",
        "application/json; charset = utf-8",
        'application/json; charset="unterminated',
        'application/json; charset=""',
        "application/json\r\n",
        "application/json; charset=utf\x008",
        'application/json; charset="a\\\\b"',
        'application/json; charset="a\\',
        'application/json; charset="a\\\\',
        'application/json; charset="a\rb"',
        'application/json; charset="a\x00b"',
        'application/json; charset="a\x7fb"',
        'application/json; charset="a\x80b"',
        'application/json; charset="a\x0bb"',
        'application/json; charset="a\x0cb"',
        'application/json; charset="a\\\x7f"',
        'application/json; charset="a\\\x80"',
        # Generic parameter bound vs RFC 2046 § 5.1.1 multipart delimiter rules
        "multipart/form-data; boundary=" + "b" * 70,
        "multipart/form-data; boundary=" + "b" * 71,
        'multipart/form-data; boundary="abc "',
        "multipart/form-data; boundary=" + "b" * MAX_PARAM_VALUE_BYTES,
        "multipart/form-data; boundary=" + "b" * (MAX_PARAM_VALUE_BYTES + 1),
        "application/json; " + "x" * MAX_TOKEN_BYTES + "=1",
        "application/json; " + "x" * (MAX_TOKEN_BYTES + 1) + "=1",
        "text/html" + " " * (MAX_HEADER_BYTES - len("text/html")),
        "text/html" + " " * (MAX_HEADER_BYTES - len("text/html") + 1),
    ]

    mt_cases = [
        "",
        "   ",
        "Application/JSON",
        "text/html",
        "text/*foo",
        "a*b/c",
        "*/*",
        "text/*",
        "*/html",
        "text",
        "text / html",
        "text/html; charset=utf-8",
        "text/html/extra",
        "a" * MAX_TOKEN_BYTES + "/" + "b" * MAX_TOKEN_BYTES,
        "a" * (MAX_TOKEN_BYTES + 1) + "/b",
        "text/html" + " " * (MAX_HEADER_BYTES - len("text/html")),
        "text/html" + " " * (MAX_HEADER_BYTES - len("text/html") + 1),
    ]

    q_cases = [
        "",
        "0",
        "0.",
        "0.0",
        "0.00",
        "0.000",
        "0.5",
        "0.05",
        "0.005",
        "0.123",
        "1",
        "1.",
        "1.0",
        "1.00",
        "1.000",
        "1.001",
        "1.1",
        "1.0000",
        "0.1234",
        "2",
        "-0.5",
        ".5",
        "01",
        "00.5",
        "abc",
        "0.5a",
    ]
    return select_cases, ct_cases, mt_cases, q_cases


def encode_header(hdr):
    if hdr is None:
        return "<ABSENT>"
    if hdr == "":
        return "<EMPTY>"
    return hdr.encode("latin1").hex()


def main():
    if len(sys.argv) != 3:
        sys.exit("usage: oracle.py /path/to/media_type_check /path/to/scratch_batch.tsv")
    binary, batch_path = sys.argv[1], sys.argv[2]
    select_cases, ct_cases, mt_cases, q_cases = build_vectors()

    expected = []
    with open(batch_path, "w", encoding="utf-8") as f:
        for hdr, offs in select_cases:
            h_field = encode_header(hdr)
            o_field = "<EMPTY>" if not offs else "|".join(offs)
            f.write(f"SELECT\t{h_field}\t{o_field}\n")
            expected.append(("SELECT", f"hdr={hdr!r} offers={offs!r}", oracle_select(hdr, offs)))
        for hdr in ct_cases:
            h_field = encode_header(hdr)
            f.write(f"CT\t{h_field}\n")
            expected.append(("CT", f"ct={hdr!r}", oracle_content_type(hdr)))
        for hdr in mt_cases:
            h_field = encode_header(hdr)
            f.write(f"MT\t{h_field}\n")
            expected.append(("MT", f"mt={hdr!r}", oracle_media_type(hdr)))
        for raw in q_cases:
            h_field = encode_header(raw)
            f.write(f"Q\t{h_field}\n")
            expected.append(("Q", f"q={raw!r}", oracle_qvalue(raw)))

    proc = subprocess.run([binary, "--batch", batch_path], capture_output=True, text=True, check=True)
    got_lines = [line for line in proc.stdout.splitlines() if line]
    if len(got_lines) != len(expected):
        sys.exit(f"line count mismatch: expected {len(expected)}, got {len(got_lines)}")

    failures = 0
    for i, ((kind, desc, exp), line) in enumerate(zip(expected, got_lines)):
        parts = line.split("\t", 1)
        got = parts[1] if len(parts) == 2 else line
        if got != exp:
            failures += 1
            if failures <= 20:
                print(f"FAIL case {i} ({kind} {desc}): expected {exp}, got {got}")

    print(f"media_type oracle: {len(expected)} cases, {failures} failed")
    if failures:
        sys.exit(1)


if __name__ == "__main__":
    main()
