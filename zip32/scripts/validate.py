#!/usr/bin/env python3
"""Forward oracle, reverse oracle, and systematic corruption mutation suite for `shed_zip32`.

Usage:
    PYTHONDONTWRITEBYTECODE=1 python3 -I -B zip32/scripts/validate.py <BIN_DIR> <OUT_DIR>

Uses Python 3 standard library only (`zipfile`, `zlib`, `xml.etree.ElementTree`,
`struct`, `subprocess`, `pathlib`, `hashlib`).
"""

import hashlib
import pathlib
import struct
import subprocess
import sys
import xml.etree.ElementTree as ET
import zipfile
import zlib

passed = 0
failed = 0
NS = {"m": "http://schemas.openxmlformats.org/spreadsheetml/2006/main"}


def check(ok, what):
    global passed, failed
    if ok:
        passed += 1
    else:
        failed += 1
        print(f"FAIL {what}")


def run_cmd(argv):
    return subprocess.run(argv, capture_output=True, text=True)


def sha256_bytes(b):
    return hashlib.sha256(b).hexdigest()


def parse_zip_structure(data):
    """Returns (locals_list, centrals_list, eocd_pos) for a deterministic STORE archive."""
    eocd_pos = len(data) - 22
    sig, disk, cd_disk, disk_entries, total_entries, cd_size, cd_offset, comment_len = struct.unpack_from(
        "<IHHHHIIH", data, eocd_pos
    )
    assert sig == 0x06054B50, f"bad eocd sig {hex(sig)}"
    centrals = []
    pos = cd_offset
    for _ in range(total_entries):
        csig = struct.unpack_from("<I", data, pos)[0]
        assert csig == 0x02014B50
        name_len = struct.unpack_from("<H", data, pos + 28)[0]
        rec_end = pos + 46 + name_len
        local_off = struct.unpack_from("<I", data, pos + 42)[0]
        centrals.append({
            "pos": pos,
            "end": rec_end,
            "name_len": name_len,
            "name_pos": pos + 46,
            "local_offset": local_off,
        })
        pos = rec_end
    locals_info = []
    for c in centrals:
        lp = c["local_offset"]
        lsig = struct.unpack_from("<I", data, lp)[0]
        assert lsig == 0x04034B50
        comp_size = struct.unpack_from("<I", data, lp + 18)[0]
        name_len = struct.unpack_from("<H", data, lp + 26)[0]
        locals_info.append({
            "pos": lp,
            "name_pos": lp + 30,
            "name_len": name_len,
            "data_pos": lp + 30 + name_len,
            "data_len": comp_size,
            "end": lp + 30 + name_len + comp_size,
        })
    return locals_info, centrals, eocd_pos, cd_offset, cd_size


def build_stored_zip(entries):
    """Builds a minimal ZIP32 STORE archive from [(name_bytes, data_bytes)]."""
    local_buf = bytearray()
    central_buf = bytearray()
    for name, payload in entries:
        off = len(local_buf)
        crc = zlib.crc32(payload) & 0xFFFFFFFF
        sz = len(payload)
        nl = len(name)
        local_buf += struct.pack("<IHHHHHIIIHH", 0x04034B50, 20, 0, 0, 0, 33, crc, sz, sz, nl, 0)
        local_buf += name
        local_buf += payload
        central_buf += struct.pack(
            "<IHHHHHHIIIHHHHHII",
            0x02014B50, 20, 20, 0, 0, 0, 33, crc, sz, sz, nl, 0, 0, 0, 0, 0, off,
        )
        central_buf += name
    eocd = struct.pack(
        "<IHHHHIIH",
        0x06054B50, 0, 0, len(entries), len(entries), len(central_buf), len(local_buf), 0,
    )
    return bytes(local_buf + central_buf + eocd)


def check_forward_oracle(bin_exe, out_dir):
    out_dir2 = out_dir.parent / (out_dir.name + "-det")
    out_dir.mkdir(parents=True, exist_ok=True)
    out_dir2.mkdir(parents=True, exist_ok=True)

    r1 = run_cmd([str(bin_exe), "--write", str(out_dir)])
    check(r1.returncode == 0, f"zip32_check --write dir1 exit 0 (got {r1.returncode}: {r1.stdout}{r1.stderr})")
    r2 = run_cmd([str(bin_exe), "--write", str(out_dir2)])
    check(r2.returncode == 0, f"zip32_check --write dir2 exit 0")

    archives = [
        ("empty.zip", 0),
        ("single.zip", 1),
        ("multi_binary.zip", 4),
        ("nested_dirs.zip", 4),
        ("synthetic_1sheet.xlsx", 6),
        ("synthetic_2sheet.xlsx", 7),
    ]
    for fname, expected_count in archives:
        p1 = out_dir / fname
        p2 = out_dir2 / fname
        b1 = p1.read_bytes()
        b2 = p2.read_bytes()
        check(sha256_bytes(b1) == sha256_bytes(b2), f"determinism {fname}: SHA256 matches across two runs")

        with zipfile.ZipFile(p1, "r") as zf:
            check(zf.testzip() is None, f"forward {fname}: zipfile.testzip() is None")
            infos = zf.infolist()
            check(len(infos) == expected_count, f"forward {fname}: entry count {len(infos)} == {expected_count}")
            for info in infos:
                check(info.compress_type == zipfile.ZIP_STORED, f"forward {fname}/{info.filename}: ZIP_STORED")
                check(info.flag_bits == 0, f"forward {fname}/{info.filename}: flag_bits == 0")
                check(info.date_time == (1980, 1, 1, 0, 0, 0), f"forward {fname}/{info.filename}: date_time == 1980-01-01 00:00:00")
                payload = zf.read(info.filename)
                check(len(payload) == info.file_size == info.compress_size, f"forward {fname}/{info.filename}: exact sizes")
                want_crc = zlib.crc32(payload) & 0xFFFFFFFF
                check(info.CRC == want_crc, f"forward {fname}/{info.filename}: zlib.crc32 agrees")

    # Check exact contents of single.zip
    with zipfile.ZipFile(out_dir / "single.zip", "r") as zf:
        check(zf.namelist() == ["hello.txt"], "forward single.zip: exact name")
        check(zf.read("hello.txt") == b"hello world\n", "forward single.zip: exact payload")

    # Check exact order/names of nested_dirs.zip
    with zipfile.ZipFile(out_dir / "nested_dirs.zip", "r") as zf:
        check(
            zf.namelist() == ["a/b/c/d.txt", ".hidden/file.txt", "dir.../dots", "a/b/sibling."],
            "forward nested_dirs.zip: exact names and order",
        )

    # Check CLI --crc-file against zlib.crc32 on multiple buffers
    crc_dir = out_dir / "crc-samples"
    crc_dir.mkdir(parents=True, exist_ok=True)
    samples = [
        ("empty.bin", b""),
        ("check.bin", b"123456789"),
        ("zeros.bin", b"\x00" * 1024),
        ("pattern.bin", bytes((i * 37 + 13) & 0xFF for i in range(4099))),
    ]
    for sname, sbytes in samples:
        sp = crc_dir / sname
        sp.write_bytes(sbytes)
        rc = run_cmd([str(bin_exe), "--crc-file", str(sp)])
        want = f"0x{zlib.crc32(sbytes) & 0xFFFFFFFF:08x}"
        got = rc.stdout.strip()
        check(rc.returncode == 0 and got == want, f"crc-file {sname}: got {got}, want {want}")

    # Parse every XML part of synthetic_1sheet.xlsx and synthetic_2sheet.xlsx
    for fname, want_sheets in [
        ("synthetic_1sheet.xlsx", ["Invoices"]),
        ("synthetic_2sheet.xlsx", ["Invoices", "Summary"]),
    ]:
        with zipfile.ZipFile(out_dir / fname, "r") as zf:
            names = zf.namelist()
            parts = {}
            for n in names:
                raw = zf.read(n)
                try:
                    parts[n] = ET.fromstring(raw)
                    check(True, f"xlsx {fname}/{n}: XML parses")
                except ET.ParseError as e:
                    check(False, f"xlsx {fname}/{n}: XML parse error: {e}")
            # Semantic checks on [Content_Types].xml
            ct_ns = "http://schemas.openxmlformats.org/package/2006/content-types"
            ct_root = parts["[Content_Types].xml"]
            defaults = {el.get("Extension"): el.get("ContentType") for el in ct_root.findall(f"{{{ct_ns}}}Default")}
            check(
                defaults.get("rels") == "application/vnd.openxmlformats-package.relationships+xml"
                and defaults.get("xml") == "application/xml",
                f"xlsx {fname}: [Content_Types].xml Default extensions",
            )
            overrides = {el.get("PartName"): el.get("ContentType") for el in ct_root.findall(f"{{{ct_ns}}}Override")}
            check(
                overrides.get("/xl/workbook.xml") == "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"
                and overrides.get("/xl/styles.xml") == "application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"
                and overrides.get("/xl/worksheets/sheet1.xml") == "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml",
                f"xlsx {fname}: [Content_Types].xml Override parts",
            )
            if len(want_sheets) >= 2:
                check(
                    overrides.get("/xl/worksheets/sheet2.xml") == "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml",
                    f"xlsx {fname}: [Content_Types].xml sheet2 Override",
                )

            # Semantic checks on _rels/.rels
            rel_ns = "http://schemas.openxmlformats.org/package/2006/relationships"
            root_rels = parts["_rels/.rels"].findall(f"{{{rel_ns}}}Relationship")
            check(
                len(root_rels) == 1
                and root_rels[0].get("Id") == "rId1"
                and root_rels[0].get("Type") == "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument"
                and root_rels[0].get("Target") == "xl/workbook.xml",
                f"xlsx {fname}: _rels/.rels officeDocument relationship",
            )

            wb_sheets = [el.get("name") for el in parts["xl/workbook.xml"].findall("m:sheets/m:sheet", NS)]
            check(wb_sheets == want_sheets, f"xlsx {fname}: sheet names {wb_sheets} == {want_sheets}")
            rels = parts["xl/_rels/workbook.xml.rels"]
            targets = {el.get("Id"): el.get("Target") for el in rels}
            check(targets.get("rId1") == "worksheets/sheet1.xml", f"xlsx {fname}: rId1 target")
            check(targets.get("rIdStyles") == "styles.xml", f"xlsx {fname}: rIdStyles target")
            if len(want_sheets) >= 2:
                check(targets.get("rId2") == "worksheets/sheet2.xml", f"xlsx {fname}: rId2 target")
            styles = parts["xl/styles.xml"]
            num_fmts = styles.findall("m:numFmts/m:numFmt", NS)
            check(len(num_fmts) == 1 and num_fmts[0].get("formatCode") == "yyyy-mm-dd", f"xlsx {fname}: styles numFmt")
            sheet1_cells = {}
            for c in parts["xl/worksheets/sheet1.xml"].iter("{%s}c" % NS["m"]):
                t = c.get("t", "n")
                if t == "inlineStr":
                    sheet1_cells[c.get("r")] = c.find("m:is/m:t", NS).text
                else:
                    sheet1_cells[c.get("r")] = c.find("m:v", NS).text
            check(sheet1_cells.get("A2") == "Widget", f"xlsx {fname}: A2 == Widget")
            check(sheet1_cells.get("B2") == "12", f"xlsx {fname}: B2 == 12")
            check(sheet1_cells.get("C2") == "123.45", f"xlsx {fname}: C2 == 123.45")
            check(sheet1_cells.get("A3") == "Gadget & Co", f"xlsx {fname}: A3 == Gadget & Co")
            if len(want_sheets) >= 2:
                s2_cells = {}
                for c in parts["xl/worksheets/sheet2.xml"].iter("{%s}c" % NS["m"]):
                    t = c.get("t", "n")
                    if t == "inlineStr":
                        s2_cells[c.get("r")] = c.find("m:is/m:t", NS).text
                    else:
                        s2_cells[c.get("r")] = c.find("m:v", NS).text
                check(s2_cells.get("A2") == "TotalQty" and s2_cells.get("B2") == "15", f"xlsx {fname}: sheet2 values")


def verify_reverse_dump(bin_exe, label, zip_path, expected_entries):
    r = run_cmd([str(bin_exe), "--parse-dump", str(zip_path)])
    lines = [ln.strip() for ln in r.stdout.splitlines() if ln.strip()]
    want_header = f"OK {len(expected_entries)}"
    ok_header = r.returncode == 0 and len(lines) == 1 + len(expected_entries) and lines[0] == want_header
    check(ok_header, f"reverse {label}: header got rc={r.returncode} lines={lines!r}, want {want_header}")
    if not ok_header:
        return
    for idx, (want_name, want_data) in enumerate(expected_entries):
        want_crc = f"0x{zlib.crc32(want_data) & 0xFFFFFFFF:08x}"
        want_line = f"{want_name} {len(want_data)} {want_crc}"
        got_line = lines[1 + idx]
        check(got_line == want_line, f"reverse {label}[{idx}]: got {got_line!r}, want {want_line!r}")


def check_reverse_oracle(bin_exe, out_dir):
    rev_dir = out_dir / "reverse"
    rev_dir.mkdir(parents=True, exist_ok=True)

    # 1. Single entry written by Python zipfile (ZIP_STORED)
    e1 = [("from_python.txt", b"hello from stdlib zipfile")]
    p1 = rev_dir / "py_single.zip"
    with zipfile.ZipFile(p1, "w", compression=zipfile.ZIP_STORED) as zf:
        for n, d in e1:
            zf.writestr(n, d)
    verify_reverse_dump(bin_exe, "py_single.zip", p1, e1)

    # 2. Multi-entry binary archive written by Python zipfile
    e2 = [
        ("a.bin", bytes(range(256))),
        ("sub/b.bin", bytes((i * 19) & 0xFF for i in range(2048))),
        ("empty.txt", b""),
    ]
    p2 = rev_dir / "py_multi.zip"
    with zipfile.ZipFile(p2, "w", compression=zipfile.ZIP_STORED) as zf:
        for n, d in e2:
            zf.writestr(n, d)
    verify_reverse_dump(bin_exe, "py_multi.zip", p2, e2)

    # 3. Synthetic XLSX written by Python zipfile
    e3 = [
        (n, f"<part name='{n}'/>".encode("ascii"))
        for n in [
            "[Content_Types].xml",
            "_rels/.rels",
            "xl/workbook.xml",
            "xl/_rels/workbook.xml.rels",
            "xl/styles.xml",
            "xl/worksheets/sheet1.xml",
        ]
    ]
    p3 = rev_dir / "py_synthetic.xlsx"
    with zipfile.ZipFile(p3, "w", compression=zipfile.ZIP_STORED) as zf:
        for n, d in e3:
            zf.writestr(n, d)
    verify_reverse_dump(bin_exe, "py_synthetic.xlsx", p3, e3)


def check_mutations(bin_exe, out_dir):
    base = (out_dir / "multi_binary.zip").read_bytes()
    locals_info, centrals, eocd_pos, cd_offset, cd_size = parse_zip_structure(base)
    mut_dir = out_dir / "mutations"
    mut_dir.mkdir(parents=True, exist_ok=True)

    # Sanity check: unmutated base parses OK 4
    bp = mut_dir / "base_ok.zip"
    bp.write_bytes(base)
    rb = run_cmd([str(bin_exe), "--parse-file", str(bp)])
    check(rb.returncode == 0 and rb.stdout.strip() == "OK 4", f"mutation base_ok: {rb.stdout.strip()}")

    results = []

    def run_mut(name, data, expected_code):
        mp = mut_dir / f"{name}.zip"
        mp.write_bytes(data)
        r = run_cmd([str(bin_exe), "--parse-file", str(mp)])
        got = r.stdout.strip()
        want = f"ERR {expected_code}"
        ok = r.returncode == 1 and got == want
        check(ok, f"mutation {name}: got rc={r.returncode} {got!r}, want rc=1 {want!r}")
        results.append((name, expected_code, got, ok))

    def copy():
        return bytearray(base)

    # 1. Offset mutations
    m = copy(); struct.pack_into("<I", m, centrals[0]["pos"] + 42, centrals[0]["local_offset"] + 1)
    run_mut("offset_local_plus1", m, "zip32.bad_offset")

    m = copy(); struct.pack_into("<I", m, centrals[0]["pos"] + 42, cd_offset)
    run_mut("offset_local_into_cd", m, "zip32.bad_offset")

    m = copy(); struct.pack_into("<I", m, centrals[0]["pos"] + 42, 0xFFFFFFFF)
    run_mut("offset_local_zip64_sentinel", m, "zip32.unsupported_profile")

    m = copy(); struct.pack_into("<I", m, eocd_pos + 16, cd_offset + 1)
    run_mut("offset_eocd_cd_plus1", m, "zip32.bad_offset")

    m = copy(); struct.pack_into("<I", m, eocd_pos + 16, cd_offset - 1)
    run_mut("offset_eocd_cd_minus1", m, "zip32.bad_offset")

    # 2. Size mutations
    m = copy(); struct.pack_into("<I", m, locals_info[0]["pos"] + 18, locals_info[0]["data_len"] + 1)
    run_mut("size_local_comp_ne_uncomp", m, "zip32.size_mismatch")

    m = copy(); struct.pack_into("<I", m, centrals[0]["pos"] + 20, locals_info[0]["data_len"] + 1)
    run_mut("size_central_comp_ne_uncomp", m, "zip32.size_mismatch")

    m = copy()
    struct.pack_into("<I", m, centrals[0]["pos"] + 20, locals_info[0]["data_len"] + 1)
    struct.pack_into("<I", m, centrals[0]["pos"] + 24, locals_info[0]["data_len"] + 1)
    run_mut("size_central_ne_local", m, "zip32.header_mismatch")

    m = copy()
    struct.pack_into("<I", m, centrals[0]["pos"] + 20, 0xFFFFFFFF)
    struct.pack_into("<I", m, centrals[0]["pos"] + 24, 0xFFFFFFFF)
    run_mut("size_zip64_sentinel", m, "zip32.unsupported_profile")

    # Truncate payload by 1 byte in entry 0 (shifts entry 1's header byte into entry 0 payload -> CrcMismatch)
    del_at0 = locals_info[0]["data_pos"]
    m = bytearray(base[:del_at0] + base[del_at0 + 1:])
    struct.pack_into("<I", m, len(m) - 22 + 16, cd_offset - 1)
    run_mut("size_truncate_entry0_payload_1byte", m, "zip32.crc_mismatch")

    # Truncate payload by 1 byte in the last entry (updates EOCD cd_offset -> Truncated)
    del_at = locals_info[-1]["data_pos"]
    m = bytearray(base[:del_at] + base[del_at + 1:])
    struct.pack_into("<I", m, len(m) - 22 + 16, cd_offset - 1)
    run_mut("size_truncate_payload_1byte", m, "zip32.truncated")

    # 3. Name mutations
    m = copy(); m[locals_info[0]["name_pos"]] ^= 0x01
    run_mut("name_flip_local_only", m, "zip32.header_mismatch")

    m = copy(); m[centrals[0]["name_pos"]] ^= 0x01
    run_mut("name_flip_central_only", m, "zip32.header_mismatch")

    # alpha.bin is 9 bytes; replace with same-length invalid names
    for label, bad in [
        ("name_dotdot", b"../evil.x"),
        ("name_abs", b"/abs.file"),
        ("name_backslash", b"a\\b.c.bin"),
        ("name_colon", b"C:drive.x"),
    ]:
        assert len(bad) == locals_info[0]["name_len"]
        m = copy()
        m[centrals[0]["name_pos"]:centrals[0]["name_pos"] + len(bad)] = bad
        run_mut(label, m, "zip32.bad_entry_name")

    dup_archive = build_stored_zip([(b"same.bin", b"one"), (b"same.bin", b"two")])
    run_mut("name_duplicate_entry", dup_archive, "zip32.duplicate_entry_name")

    # 4. Order mutations
    rec0 = base[centrals[0]["pos"]:centrals[0]["end"]]
    rec1 = base[centrals[1]["pos"]:centrals[1]["end"]]
    m = bytearray(base[:centrals[0]["pos"]] + rec1 + rec0 + base[centrals[1]["end"]:])
    run_mut("order_swap_central_records", m, "zip32.bad_offset")

    # 5. Count mutations
    m = copy()
    struct.pack_into("<H", m, eocd_pos + 8, 5)
    struct.pack_into("<H", m, eocd_pos + 10, 5)
    run_mut("count_total_plus1", m, "zip32.truncated")

    m = copy()
    struct.pack_into("<H", m, eocd_pos + 8, 3)
    struct.pack_into("<H", m, eocd_pos + 10, 3)
    run_mut("count_total_minus1", m, "zip32.trailing_bytes")

    m = copy()
    struct.pack_into("<H", m, eocd_pos + 8, 3)
    struct.pack_into("<H", m, eocd_pos + 10, 4)
    run_mut("count_disk_ne_total", m, "zip32.unsupported_profile")

    m = copy()
    struct.pack_into("<H", m, eocd_pos + 8, 0xFFFF)
    struct.pack_into("<H", m, eocd_pos + 10, 0xFFFF)
    run_mut("count_zip64_sentinel", m, "zip32.unsupported_profile")

    # 6. CRC mutations
    m = copy(); m[locals_info[0]["pos"] + 14] ^= 0x01
    run_mut("crc_flip_local_only", m, "zip32.header_mismatch")

    m = copy(); m[centrals[0]["pos"] + 16] ^= 0x01
    run_mut("crc_flip_central_only", m, "zip32.header_mismatch")

    m = copy()
    m[locals_info[0]["pos"] + 14] ^= 0x01
    m[centrals[0]["pos"] + 16] ^= 0x01
    run_mut("crc_flip_both", m, "zip32.crc_mismatch")

    m = copy(); m[locals_info[0]["data_pos"]] ^= 0x01
    run_mut("crc_flip_payload_bit", m, "zip32.crc_mismatch")

    # 7. End record mutations
    m = copy(); m[eocd_pos] ^= 0xFF
    run_mut("eocd_bad_signature", m, "zip32.bad_signature")

    m = copy(); struct.pack_into("<H", m, eocd_pos + 4, 1)
    run_mut("eocd_nonzero_disk", m, "zip32.unsupported_profile")

    m = copy(); struct.pack_into("<H", m, eocd_pos + 6, 1)
    run_mut("eocd_nonzero_cd_disk", m, "zip32.unsupported_profile")

    m = copy(); struct.pack_into("<I", m, eocd_pos + 12, cd_size + 1)
    run_mut("eocd_cd_size_plus1", m, "zip32.bad_offset")

    m = copy(); struct.pack_into("<I", m, eocd_pos + 12, cd_size - 1)
    run_mut("eocd_cd_size_minus1", m, "zip32.bad_offset")

    m = copy(); struct.pack_into("<H", m, eocd_pos + 20, 3)
    run_mut("eocd_comment_len_3_inplace", m, "zip32.unsupported_profile")

    m = copy(); struct.pack_into("<H", m, eocd_pos + 20, 3); m += b"abc"
    run_mut("eocd_comment_len_3_with_bytes", m, "zip32.bad_signature")

    run_mut("eocd_truncate_21_bytes", base[:21], "zip32.truncated")

    run_mut("eocd_trailing_garbage_1byte", base + b"\x00", "zip32.bad_signature")

    # 8. Unsupported profile mutations
    m = copy(); struct.pack_into("<H", m, locals_info[0]["pos"] + 8, 8)
    run_mut("profile_local_method_deflate", m, "zip32.unsupported_profile")

    m = copy(); struct.pack_into("<H", m, centrals[0]["pos"] + 10, 8)
    run_mut("profile_central_method_deflate", m, "zip32.unsupported_profile")

    m = copy(); struct.pack_into("<H", m, centrals[0]["pos"] + 8, 0x0001)
    run_mut("profile_flag_encrypted", m, "zip32.unsupported_profile")

    m = copy(); struct.pack_into("<H", m, centrals[0]["pos"] + 8, 0x0008)
    run_mut("profile_flag_data_descriptor", m, "zip32.unsupported_profile")

    m = copy(); struct.pack_into("<H", m, centrals[0]["pos"] + 8, 0x0800)
    run_mut("profile_flag_utf8", m, "zip32.unsupported_profile")

    # extra_len = 4 + 4 bytes in central record 0, adjusting EOCD cd_size by +4
    c0_end = centrals[0]["end"]
    m = bytearray(base[:c0_end] + b"\x01\x00\x00\x00" + base[c0_end:])
    struct.pack_into("<H", m, centrals[0]["pos"] + 30, 4)
    struct.pack_into("<I", m, len(m) - 22 + 12, cd_size + 4)
    run_mut("profile_extra_len_4_plus_bytes", m, "zip32.unsupported_profile")

    # CD comment_len = 2 + 2 bytes in central record 0, adjusting EOCD cd_size by +2
    m = bytearray(base[:c0_end] + b"hi" + base[c0_end:])
    struct.pack_into("<H", m, centrals[0]["pos"] + 32, 2)
    struct.pack_into("<I", m, len(m) - 22 + 12, cd_size + 2)
    run_mut("profile_cd_comment_len_2_plus_bytes", m, "zip32.unsupported_profile")

    m = copy(); struct.pack_into("<H", m, centrals[0]["pos"] + 6, 45)
    run_mut("profile_version_needed_45", m, "zip32.unsupported_profile")

    # 9. Additional structural & header mutations
    # Local header extra_len = 4 + 4 bytes (adjust subsequent local_offsets and EOCD cd_offset by +4)
    l0_name_end = locals_info[0]["data_pos"]
    m = bytearray(base[:l0_name_end] + b"\x01\x00\x00\x00" + base[l0_name_end:])
    struct.pack_into("<H", m, locals_info[0]["pos"] + 28, 4)
    for c_info in centrals[1:]:
        struct.pack_into("<I", m, c_info["pos"] + 4 + 42, c_info["local_offset"] + 4)
    struct.pack_into("<I", m, len(m) - 22 + 16, cd_offset + 4)
    run_mut("profile_local_extra_len_4_plus_bytes", m, "zip32.unsupported_profile")

    # name_len = 0 in central header (and local header)
    m = copy()
    struct.pack_into("<H", m, centrals[0]["pos"] + 28, 0)
    struct.pack_into("<H", m, locals_info[0]["pos"] + 26, 0)
    run_mut("name_len_zero", m, "zip32.bad_entry_name")

    # 1 gap byte between last local entry and central directory (adjust EOCD cd_offset by +1)
    m = bytearray(base[:cd_offset] + b"\xaa" + base[cd_offset:])
    struct.pack_into("<I", m, len(m) - 22 + 16, cd_offset + 1)
    run_mut("order_gap_byte_before_cd", m, "zip32.trailing_bytes")

    print(f"mutations: {sum(1 for r in results if r[3])}/{len(results)} refused with exact expected code")
    for name, want, got, ok in results:
        status = "OK" if ok else "FAIL"
        print(f"  [{status}] {name}: {got} (want ERR {want})")


def main():
    if len(sys.argv) != 3:
        print("usage: validate.py <BIN_DIR> <OUT_DIR>", file=sys.stderr)
        sys.exit(2)
    bin_dir = pathlib.Path(sys.argv[1])
    out_dir = pathlib.Path(sys.argv[2])
    bin_exe = bin_dir / "zip32_check"

    check_forward_oracle(bin_exe, out_dir)
    check_reverse_oracle(bin_exe, out_dir)
    check_mutations(bin_exe, out_dir)

    print(f"validate: {passed} passed, {failed} failed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
