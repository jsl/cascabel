//! Self-check of `shed_zip32` (Rust dialect; built as `zip32_check`).
//!
//! Modes:
//!   zip32_check                 runs comprehensive behavioral & boundary checks
//!   zip32_check --write DIR     writes synthetic test archives to DIR
//!   zip32_check --parse-file P  parses bytes at P; prints `OK <count>` (exit 0) or `ERR <code>` (exit 1)
//!   zip32_check --parse-dump P  parses bytes at P; prints `OK <count>` then `<name> <len> 0x<crc32>` per entry
//!   zip32_check --crc-file P    prints IEEE 802.3 CRC-32 of bytes at P as `0x%08x` (exit 0)

use shed_zip32::codec::{
    parse_central_header_at, parse_eocd_at, parse_local_header_at, push_central_header, push_eocd,
    push_local_header, push_u16, push_u32, read_u16_at, read_u32_at, CentralHeader, EocdRecord,
    LocalHeader,
};
use shed_zip32::crc::{crc32, crc32_update, Crc32Hasher};
use shed_zip32::error::Error;
use shed_zip32::layout::{plan_layout, EntryDim, LayoutPlan};
use shed_zip32::limits::{
    central_record_len, checked_layout_step, checked_remaining_budget, checked_sub_u64,
    entry_dims_ok, final_geometry, local_record_len, validate_entry_meta, LayoutCursor,
    MAX_ENTRIES, MAX_U16, MAX_U32,
};
use shed_zip32::name::{bytes_eq, contains_name, has_duplicate_names, is_segment_byte, valid_entry_name, validate_new_entry_name};
use shed_zip32::reader::{parse_archive, roundtrip_verify};
use shed_zip32::writer::{write_archive, ArchiveEntry, ZipWriter};

struct Checks {
    passed: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            if self.failed <= 50 {
                println!("FAIL {}", what);
            }
        }
    }
}

fn hex32(v: u32) -> String {
    let digits = b"0123456789abcdef";
    let mut out: Vec<u8> = Vec::new();
    out.push(b'0');
    out.push(b'x');
    let mut shift: i32 = 28;
    while shift >= 0 {
        let nib = ((v >> (shift as u32)) & 0x0f) as usize;
        out.push(digits[nib]);
        shift -= 4;
    }
    match String::from_utf8(out) {
        Ok(s) => s,
        Err(_) => String::from("0x00000000"),
    }
}

fn synthetic_binary(len: usize, seed: u32) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut x = seed;
    let mut i: usize = 0;
    while i < len {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        out.push(((x >> 24) ^ (i as u32)) as u8);
        i += 1;
    }
    out
}

fn repeated(b: u8, len: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut i: usize = 0;
    while i < len {
        out.push(b);
        i += 1;
    }
    out
}

fn xml_content_types(sheets: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n");
    out.extend_from_slice(b"<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">");
    out.extend_from_slice(b"<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>");
    out.extend_from_slice(b"<Default Extension=\"xml\" ContentType=\"application/xml\"/>");
    out.extend_from_slice(b"<Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>");
    out.extend_from_slice(b"<Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>");
    out.extend_from_slice(b"<Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>");
    if sheets >= 2 {
        out.extend_from_slice(b"<Override PartName=\"/xl/worksheets/sheet2.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>");
    }
    out.extend_from_slice(b"</Types>");
    out
}

fn xml_root_rels() -> Vec<u8> {
    b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>".to_vec()
}

fn xml_workbook(sheets: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n");
    out.extend_from_slice(b"<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><bookViews><workbookView activeTab=\"0\"/></bookViews><sheets>");
    out.extend_from_slice(b"<sheet name=\"Invoices\" sheetId=\"1\" r:id=\"rId1\"/>");
    if sheets >= 2 {
        out.extend_from_slice(b"<sheet name=\"Summary\" sheetId=\"2\" r:id=\"rId2\"/>");
    }
    out.extend_from_slice(b"</sheets></workbook>");
    out
}

fn xml_workbook_rels(sheets: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n");
    out.extend_from_slice(b"<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">");
    out.extend_from_slice(b"<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/>");
    if sheets >= 2 {
        out.extend_from_slice(b"<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet2.xml\"/>");
    }
    out.extend_from_slice(b"<Relationship Id=\"rIdStyles\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>");
    out.extend_from_slice(b"</Relationships>");
    out
}

fn xml_styles() -> Vec<u8> {
    b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><numFmts count=\"1\"><numFmt numFmtId=\"164\" formatCode=\"yyyy-mm-dd\"/></numFmts><fonts count=\"2\"><font><sz val=\"11\"/><name val=\"Calibri\"/><family val=\"2\"/></font><font><b/><sz val=\"11\"/><name val=\"Calibri\"/><family val=\"2\"/></font></fonts><fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill></fills><borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs><cellXfs count=\"3\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/><xf numFmtId=\"0\" fontId=\"1\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyFont=\"1\" quotePrefix=\"1\"/><xf numFmtId=\"164\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/></cellXfs><cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>".to_vec()
}

fn xml_sheet1() -> Vec<u8> {
    b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><dimension ref=\"A1:C3\"/><sheetData><row r=\"1\"><c r=\"A1\" s=\"1\" t=\"inlineStr\"><is><t>Item</t></is></c><c r=\"B1\" s=\"1\" t=\"inlineStr\"><is><t>Qty</t></is></c><c r=\"C1\" s=\"1\" t=\"inlineStr\"><is><t>Amount</t></is></c></row><row r=\"2\"><c r=\"A2\" t=\"inlineStr\"><is><t>Widget</t></is></c><c r=\"B2\"><v>12</v></c><c r=\"C2\"><v>123.45</v></c></row><row r=\"3\"><c r=\"A3\" t=\"inlineStr\"><is><t>Gadget &amp; Co</t></is></c><c r=\"B3\"><v>3</v></c><c r=\"C3\"><v>45.00</v></c></row></sheetData></worksheet>".to_vec()
}

fn xml_sheet2() -> Vec<u8> {
    b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><dimension ref=\"A1:B2\"/><sheetData><row r=\"1\"><c r=\"A1\" s=\"1\" t=\"inlineStr\"><is><t>Metric</t></is></c><c r=\"B1\" s=\"1\" t=\"inlineStr\"><is><t>Value</t></is></c></row><row r=\"2\"><c r=\"A2\" t=\"inlineStr\"><is><t>TotalQty</t></is></c><c r=\"B2\"><v>15</v></c></row></sheetData></worksheet>".to_vec()
}

fn xlsx_entries(sheets: usize) -> Vec<ArchiveEntry> {
    let mut entries: Vec<ArchiveEntry> = Vec::new();
    entries.push(ArchiveEntry::new(b"[Content_Types].xml".to_vec(), xml_content_types(sheets)));
    entries.push(ArchiveEntry::new(b"_rels/.rels".to_vec(), xml_root_rels()));
    entries.push(ArchiveEntry::new(b"xl/workbook.xml".to_vec(), xml_workbook(sheets)));
    entries.push(ArchiveEntry::new(b"xl/_rels/workbook.xml.rels".to_vec(), xml_workbook_rels(sheets)));
    entries.push(ArchiveEntry::new(b"xl/styles.xml".to_vec(), xml_styles()));
    entries.push(ArchiveEntry::new(b"xl/worksheets/sheet1.xml".to_vec(), xml_sheet1()));
    if sheets >= 2 {
        entries.push(ArchiveEntry::new(b"xl/worksheets/sheet2.xml".to_vec(), xml_sheet2()));
    }
    entries
}

fn multi_binary_entries() -> Vec<ArchiveEntry> {
    let mut entries: Vec<ArchiveEntry> = Vec::new();
    entries.push(ArchiveEntry::new(b"alpha.bin".to_vec(), synthetic_binary(257, 0x12345678)));
    entries.push(ArchiveEntry::new(b"dir/beta.txt".to_vec(), b"hello zip32 store world\n".to_vec()));
    entries.push(ArchiveEntry::new(b"empty.dat".to_vec(), Vec::new()));
    entries.push(ArchiveEntry::new(b"nested/sub/gamma.bin".to_vec(), synthetic_binary(1024, 0xdeadbeef)));
    entries
}

fn nested_dir_entries() -> Vec<ArchiveEntry> {
    let mut entries: Vec<ArchiveEntry> = Vec::new();
    entries.push(ArchiveEntry::new(b"a/b/c/d.txt".to_vec(), b"deep".to_vec()));
    entries.push(ArchiveEntry::new(b".hidden/file.txt".to_vec(), b"dotprefix".to_vec()));
    entries.push(ArchiveEntry::new(b"dir.../dots".to_vec(), b"three-dots".to_vec()));
    entries.push(ArchiveEntry::new(b"a/b/sibling.".to_vec(), b"trailing-dot".to_vec()));
    entries
}

fn write_or_fail(c: &mut Checks, path: &str, entries: &[ArchiveEntry]) {
    match write_archive(entries) {
        Ok(bytes) => {
            c.check(std::fs::write(path, bytes).is_ok(), &format!("write {}", path));
        }
        Err(e) => {
            c.check(false, &format!("write_archive {} failed: {}", path, e.code()));
        }
    }
}

fn check_limits(c: &mut Checks) {
    // checked_sub_u64 underflow & exact boundaries
    c.check(checked_sub_u64(0, 0) == Some(0), "checked_sub_u64(0, 0)");
    c.check(checked_sub_u64(0, 1) == None, "checked_sub_u64(0, 1) underflow");
    c.check(checked_sub_u64(MAX_U32, MAX_U32) == Some(0), "checked_sub_u64(MAX_U32, MAX_U32)");
    c.check(checked_sub_u64(MAX_U32, MAX_U32 + 1) == None, "checked_sub_u64(MAX_U32, MAX_U32+1) underflow");
    c.check(checked_sub_u64(65535, 65534) == Some(1), "checked_sub_u64(65535, 65534)");
    c.check(checked_sub_u64(65534, 65535) == None, "checked_sub_u64(65534, 65535) underflow");

    // entry_dims_ok / record lengths
    c.check(entry_dims_ok(65535, 0), "entry_dims_ok max name_len");
    c.check(!entry_dims_ok(65536, 0), "entry_dims_ok name_len 65536 rejected");
    c.check(entry_dims_ok(1, MAX_U32 - 31), "entry_dims_ok exact MAX_U32 local record");
    c.check(!entry_dims_ok(1, MAX_U32 - 30), "entry_dims_ok MAX_U32+1 local record rejected");
    c.check(local_record_len(10, 20) == Some(60), "local_record_len(10, 20)");
    c.check(local_record_len(65536, 0) == None, "local_record_len overflow name");
    c.check(central_record_len(65535) == Some(46 + 65535), "central_record_len max");
    c.check(central_record_len(65536) == None, "central_record_len 65536 rejected");

    // checked_remaining_budget
    c.check(checked_remaining_budget(0, 0) == Some(MAX_U32 - 22), "budget empty");
    c.check(checked_remaining_budget(MAX_U32 - 22, 0) == Some(0), "budget exact zero");
    c.check(checked_remaining_budget(MAX_U32 - 21, 0) == None, "budget 4294967296 rejected");
    c.check(checked_remaining_budget(MAX_U32, 0) == None, "budget local MAX_U32 rejected");
    c.check(checked_remaining_budget(MAX_U32 + 1, 0) == None, "budget local MAX_U32+1 rejected");

    // checked_layout_step boundaries (no large allocation)
    match checked_layout_step(MAX_ENTRIES - 1, 0, 0, 1, 0) {
        Ok((nc, nl, nce)) => c.check(nc == MAX_ENTRIES && nl == 31 && nce == 47, "step at 65533 -> 65534 ok"),
        Err(_) => c.check(false, "step at 65533 should succeed"),
    }
    match checked_layout_step(MAX_ENTRIES, 0, 0, 1, 0) {
        Err(e) => c.check(e == Error::TooManyEntries && e.code() == "zip32.too_many_entries", "step at 65534 TooManyEntries"),
        Ok(_) => c.check(false, "step at 65534 should fail"),
    }
    match checked_layout_step(MAX_ENTRIES + 1, 0, 0, 1, 0) {
        Err(e) => c.check(e == Error::TooManyEntries, "step at 65535 TooManyEntries"),
        Ok(_) => c.check(false, "step at 65535 should fail"),
    }
    match checked_layout_step(0, 0, 0, MAX_U16, 0) {
        Ok((_, nl, nce)) => c.check(nl == 30 + MAX_U16 && nce == 46 + MAX_U16, "step name_len 65535 ok"),
        Err(_) => c.check(false, "step name_len 65535 should succeed"),
    }
    match checked_layout_step(0, 0, 0, MAX_U16 + 1, 0) {
        Err(e) => c.check(e == Error::NameTooLong && e.code() == "zip32.name_too_long", "step name_len 65536 NameTooLong"),
        Ok(_) => c.check(false, "step name_len 65536 should fail"),
    }
    // Exact 4294967295 archive size vs 4294967296
    // delta for (name_len=1, data_len=0) is 31 + 47 = 78
    let fit_local = MAX_U32 - 22 - 78;
    match checked_layout_step(0, fit_local, 0, 1, 0) {
        Ok((_, nl, nce)) => c.check(nl + nce + 22 == MAX_U32, "step exact total 4294967295 ok"),
        Err(_) => c.check(false, "step exact total 4294967295 should succeed"),
    }
    match checked_layout_step(0, fit_local + 1, 0, 1, 0) {
        Err(e) => c.check(e == Error::TooLarge && e.code() == "zip32.too_large", "step total 4294967296 TooLarge"),
        Ok(_) => c.check(false, "step total 4294967296 should fail"),
    }
    // Error precedence: count >= 65534 beats name_len > 65535 and too large
    match checked_layout_step(MAX_ENTRIES, MAX_U32, MAX_U32, MAX_U16 + 1, MAX_U32) {
        Err(e) => c.check(e == Error::TooManyEntries, "precedence TooManyEntries first"),
        Ok(_) => c.check(false, "precedence TooManyEntries"),
    }
    match checked_layout_step(0, MAX_U32, MAX_U32, MAX_U16 + 1, MAX_U32) {
        Err(e) => c.check(e == Error::NameTooLong, "precedence NameTooLong before TooLarge"),
        Ok(_) => c.check(false, "precedence NameTooLong"),
    }

    // final_geometry boundaries
    match final_geometry(MAX_ENTRIES, MAX_U32 - 22, 0) {
        Ok(g) => c.check(g.total_size() == MAX_U32 && g.entry_count() == MAX_ENTRIES, "final_geometry exact MAX_U32 ok"),
        Err(_) => c.check(false, "final_geometry exact MAX_U32 should succeed"),
    }
    match final_geometry(MAX_ENTRIES + 1, 0, 0) {
        Err(e) => c.check(e == Error::TooManyEntries, "final_geometry 65535 TooManyEntries"),
        Ok(_) => c.check(false, "final_geometry 65535 should fail"),
    }
    match final_geometry(0, MAX_U32 - 21, 0) {
        Err(e) => c.check(e == Error::TooLarge, "final_geometry 4294967296 TooLarge"),
        Ok(_) => c.check(false, "final_geometry 4294967296 should fail"),
    }

    // validate_entry_meta
    c.check(validate_entry_meta(1, 4294967294, 4294967294, 0, 0, 0, 0) == Ok(()), "meta size 4294967294 ok");
    c.check(validate_entry_meta(1, 4294967295, 4294967295, 0, 0, 0, 0) == Err(Error::UnsupportedProfile), "meta size 4294967295 sentinel");
    c.check(validate_entry_meta(1, 4294967296, 4294967296, 0, 0, 0, 0) == Err(Error::TooLarge), "meta size 4294967296 too large");
    c.check(validate_entry_meta(1, 4294967295, 5, 0, 0, 0, 0) == Err(Error::SizeMismatch), "meta comp sentinel mismatch");
    c.check(validate_entry_meta(1, 5, 4294967295, 0, 0, 0, 0) == Err(Error::SizeMismatch), "meta uncomp sentinel mismatch");
    c.check(validate_entry_meta(1, 0, 0, 0, 0, 0, 0) == Ok(()), "meta valid empty");
    c.check(validate_entry_meta(0, 0, 0, 0, 0, 0, 0) == Err(Error::BadEntryName), "meta empty name");
    c.check(validate_entry_meta(65536, 0, 0, 0, 0, 0, 0) == Err(Error::NameTooLong), "meta long name");
    c.check(validate_entry_meta(1, 0, 0, 8, 0, 0, 0) == Err(Error::UnsupportedProfile), "meta deflate");
    c.check(validate_entry_meta(1, 0, 0, 0, 1, 0, 0) == Err(Error::UnsupportedProfile), "meta flags");
    c.check(validate_entry_meta(1, 0, 0, 0, 0, 1, 0) == Err(Error::UnsupportedProfile), "meta extra");
    c.check(validate_entry_meta(1, 0, 0, 0, 0, 0, 1) == Err(Error::UnsupportedProfile), "meta comment");
    c.check(validate_entry_meta(1, 10, 11, 0, 0, 0, 0) == Err(Error::SizeMismatch), "meta size mismatch");
    c.check(validate_entry_meta(1, MAX_U32 + 1, MAX_U32 + 1, 0, 0, 0, 0) == Err(Error::TooLarge), "meta size > MAX_U32");

    // LayoutCursor basic
    let cur = LayoutCursor::new();
    c.check(cur.count() == 0 && cur.local_end() == 0 && cur.central_len() == 0, "cursor new zero");
    c.check(cur.final_archive_size() == 22, "cursor empty final size 22");
    c.check(cur.remaining_budget() == MAX_U32 - 22, "cursor empty budget");
}

fn check_layout(c: &mut Checks) {
    let mut plan = LayoutPlan::new();
    let e0 = match plan.push(5, 10) {
        Ok(e) => e,
        Err(_) => { c.check(false, "plan push e0"); return; }
    };
    let e1 = match plan.push(12, 0) {
        Ok(e) => e,
        Err(_) => { c.check(false, "plan push e1"); return; }
    };
    let e2 = match plan.push(3, 100) {
        Ok(e) => e,
        Err(_) => { c.check(false, "plan push e2"); return; }
    };
    c.check(plan.len() == 3, "plan len 3");
    // Contiguity
    c.check(e0.local_offset() == 0 && e0.payload_start() == 35 && e0.payload_end() == 45 && e0.local_end() == 45, "e0 placement");
    c.check(e1.local_offset() == e0.local_end() && e1.payload_start() == 87 && e1.local_end() == 87, "e1 contiguous");
    c.check(e2.local_offset() == e1.local_end() && e2.payload_start() == 120 && e2.local_end() == 220, "e2 contiguous");
    // Central directory contiguity
    c.check(e0.central_offset() == 0 && e0.central_end() == 51, "e0 central");
    c.check(e1.central_offset() == 51 && e1.central_end() == 109, "e1 central");
    c.check(e2.central_offset() == 109 && e2.central_end() == 158, "e2 central");
    // Body disjointness
    c.check(e0.payload_end() <= e1.payload_start(), "e0/e1 bodies disjoint");
    c.check(e1.payload_end() <= e2.payload_start(), "e1/e2 bodies disjoint");
    // resolve_local_offset
    c.check(plan.resolve_local_offset(0) == Some(0), "resolve offset 0 -> 0");
    c.check(plan.resolve_local_offset(45) == Some(1), "resolve offset 45 -> 1");
    c.check(plan.resolve_local_offset(87) == Some(2), "resolve offset 87 -> 2");
    c.check(plan.resolve_local_offset(1) == None, "resolve offset 1 -> None");
    c.check(plan.resolve_local_offset(220) == None, "resolve offset 220 -> None");
    // Atomic failure leaves state unchanged
    let before_count = plan.cursor().count();
    let before_local = plan.cursor().local_end();
    let before_central = plan.cursor().central_len();
    let before_len = plan.len();
    c.check(plan.push(65536, 0).is_err(), "plan push 65536 fails");
    c.check(plan.push(1, MAX_U32).is_err(), "plan push MAX_U32 data fails");
    c.check(
        plan.len() == before_len
            && plan.cursor().count() == before_count
            && plan.cursor().local_end() == before_local
            && plan.cursor().central_len() == before_central,
        "plan atomic unchanged on failure",
    );
    // plan_layout composition
    let dims = vec![EntryDim::new(5, 10), EntryDim::new(12, 0), EntryDim::new(3, 100)];
    match plan_layout(&dims) {
        Ok(p2) => {
            let g1 = plan.geometry();
            let g2 = p2.geometry();
            c.check(
                g1.entry_count() == g2.entry_count()
                    && g1.cd_offset() == g2.cd_offset()
                    && g1.cd_size() == g2.cd_size()
                    && g1.total_size() == g2.total_size(),
                "plan_layout matches incremental push",
            );
        }
        Err(_) => c.check(false, "plan_layout should succeed"),
    }
    let bad_dims = vec![EntryDim::new(1, 0), EntryDim::new(65536, 0)];
    match plan_layout(&bad_dims) {
        Err(e) => c.check(e == Error::NameTooLong, "plan_layout reports NameTooLong"),
        Ok(_) => c.check(false, "plan_layout should fail on 65536"),
    }
}

fn check_names(c: &mut Checks) {
    // Valid names including all 6 XLSX names and dot edge cases
    let valid: [&[u8]; 12] = [
        b"[Content_Types].xml",
        b"_rels/.rels",
        b"xl/workbook.xml",
        b"xl/_rels/workbook.xml.rels",
        b"xl/styles.xml",
        b"xl/worksheets/sheet1.xml",
        b"xl/worksheets/sheet2.xml",
        b"...",
        b".a",
        b"a.",
        b"a/.../b",
        b"file-1_2.bin",
    ];
    let mut i: usize = 0;
    while i < valid.len() {
        c.check(valid_entry_name(valid[i]), "valid name accepted");
        i += 1;
    }

    // Invalid names
    let invalid: [&[u8]; 16] = [
        b"",
        b"/a",
        b"a/",
        b"a//b",
        b".",
        b"..",
        b"a/../b",
        b"a/./b",
        b"../a",
        b"a/..",
        b"a\\b",
        b"C:drive",
        b"has space",
        b"a\x00b",
        b"a\x7fb",
        b"a\x80b",
    ];
    let mut j: usize = 0;
    while j < invalid.len() {
        c.check(!valid_entry_name(invalid[j]), "invalid name rejected");
        j += 1;
    }

    // 65535 valid vs 65536 rejected
    let name_65535 = repeated(b'x', 65535);
    let name_65536 = repeated(b'x', 65536);
    c.check(valid_entry_name(&name_65535), "65535-byte name valid");
    c.check(!valid_entry_name(&name_65536), "65536-byte name invalid");

    // is_segment_byte exhaustively over 0..=255
    let mut b: u32 = 0;
    while b <= 255 {
        let byte = b as u8;
        let want = byte >= 33 && byte <= 126 && byte != b'/' && byte != b'\\' && byte != b':';
        c.check(is_segment_byte(byte) == want, "is_segment_byte exhaustive");
        b += 1;
    }

    // Duplicate checks
    let existing = vec![b"a.txt".to_vec(), b"dir/b.txt".to_vec()];
    c.check(bytes_eq(b"abc", b"abc") && !bytes_eq(b"abc", b"abd"), "bytes_eq");
    c.check(contains_name(&existing, b"dir/b.txt") && !contains_name(&existing, b"c.txt"), "contains_name");
    c.check(!has_duplicate_names(&existing), "no duplicates in unique list");
    let with_dup = vec![b"a.txt".to_vec(), b"b.txt".to_vec(), b"a.txt".to_vec()];
    c.check(has_duplicate_names(&with_dup), "duplicate detected");
    c.check(validate_new_entry_name(&existing, &name_65536) == Err(Error::NameTooLong), "validate_new NameTooLong");
    c.check(validate_new_entry_name(&existing, b"../bad") == Err(Error::BadEntryName), "validate_new BadEntryName");
    c.check(validate_new_entry_name(&existing, b"a.txt") == Err(Error::DuplicateEntryName), "validate_new DuplicateEntryName");
    c.check(validate_new_entry_name(&existing, b"c.txt") == Ok(()), "validate_new ok");
}

fn check_codec(c: &mut Checks) {
    let mut buf: Vec<u8> = Vec::new();
    push_u16(&mut buf, 0x3412);
    push_u32(&mut buf, 0x78563412);
    c.check(buf == vec![0x12u8, 0x34, 0x12, 0x34, 0x56, 0x78], "push_u16/u32 LE bytes");
    c.check(read_u16_at(&buf, 0) == Ok(0x3412), "read_u16_at 0");
    c.check(read_u32_at(&buf, 2) == Ok(0x78563412), "read_u32_at 2");
    c.check(read_u16_at(&buf, 5) == Err(Error::Truncated), "read_u16_at truncated");
    c.check(read_u32_at(&buf, 3) == Err(Error::Truncated), "read_u32_at truncated");
    c.check(read_u16_at(&buf, usize::MAX) == Err(Error::Truncated), "read_u16_at usize::MAX no overflow");
    c.check(read_u32_at(&buf, usize::MAX) == Err(Error::Truncated), "read_u32_at usize::MAX no overflow");

    // LocalHeader round-trip & rejections
    let lh = match LocalHeader::deterministic(0x11223344, 99, 7) {
        Ok(h) => h,
        Err(_) => { c.check(false, "LocalHeader::deterministic"); return; }
    };
    let mut lbuf: Vec<u8> = Vec::new();
    push_local_header(&mut lbuf, lh);
    c.check(lbuf.len() == 30, "local header len 30");
    c.check(parse_local_header_at(&lbuf, 0) == Ok(lh), "local header roundtrip");
    c.check(parse_local_header_at(&lbuf, 1) == Err(Error::Truncated), "local header truncated");
    c.check(parse_local_header_at(&lbuf, usize::MAX) == Err(Error::Truncated), "local header usize::MAX");
    c.check(LocalHeader::new(21, 0, 33, 0, 0, 1) == Err(Error::UnsupportedProfile), "local version 21 rejected");
    c.check(LocalHeader::new(20, 0, 33, 0, 0xFFFFFFFF, 1) == Err(Error::UnsupportedProfile), "local size sentinel rejected");
    c.check(LocalHeader::new(20, 0, 33, 0, 0, 0) == Err(Error::BadEntryName), "local empty name rejected");
    let mut lbad = lbuf.clone();
    lbad[8] = 8; // DEFLATE
    c.check(parse_local_header_at(&lbad, 0) == Err(Error::UnsupportedProfile), "local deflate rejected");
    let mut lsig = lbuf.clone();
    lsig[0] = 0;
    c.check(parse_local_header_at(&lsig, 0) == Err(Error::BadSignature), "local bad sig rejected");
    let mut lsize = lbuf.clone();
    lsize[18] = 1; // comp != uncomp
    c.check(parse_local_header_at(&lsize, 0) == Err(Error::SizeMismatch), "local size mismatch rejected");

    // CentralHeader round-trip
    let ch = match CentralHeader::deterministic(0x11223344, 99, 7, 1234) {
        Ok(h) => h,
        Err(_) => { c.check(false, "CentralHeader::deterministic"); return; }
    };
    let mut cbuf: Vec<u8> = Vec::new();
    push_central_header(&mut cbuf, ch);
    c.check(cbuf.len() == 46, "central header len 46");
    c.check(parse_central_header_at(&cbuf, 0) == Ok(ch), "central header roundtrip");
    c.check(parse_central_header_at(&cbuf, usize::MAX) == Err(Error::Truncated), "central header usize::MAX");
    let mut cbad = cbuf.clone();
    cbad[32] = 1; // comment_len != 0
    c.check(parse_central_header_at(&cbad, 0) == Err(Error::UnsupportedProfile), "central comment rejected");

    // EocdRecord round-trip
    let eocd = match EocdRecord::new(5, 300, 1000) {
        Ok(e) => e,
        Err(_) => { c.check(false, "EocdRecord::new"); return; }
    };
    let mut ebuf: Vec<u8> = Vec::new();
    push_eocd(&mut ebuf, eocd);
    c.check(ebuf.len() == 22, "eocd len 22");
    c.check(parse_eocd_at(&ebuf, 0) == Ok(eocd), "eocd roundtrip");
    c.check(parse_eocd_at(&ebuf, usize::MAX) == Err(Error::Truncated), "eocd usize::MAX");
    c.check(EocdRecord::new(65535, 0, 0) == Err(Error::UnsupportedProfile), "eocd 65535 sentinel rejected");
    let mut ebad = ebuf.clone();
    ebad[20] = 2; // comment_len != 0
    c.check(parse_eocd_at(&ebad, 0) == Err(Error::UnsupportedProfile), "eocd comment rejected");
}

fn check_crc(c: &mut Checks) {
    c.check(crc32(b"") == 0, "crc32 empty == 0");
    c.check(crc32(b"123456789") == 0xCBF43926, "crc32 123456789 == 0xCBF43926");
    let sample = synthetic_binary(97, 0xCAFEBABE);
    let full = crc32(&sample);
    let mut split: usize = 0;
    while split <= sample.len() {
        let inc = crc32_update(crc32(&sample[..split]), &sample[split..]);
        c.check(inc == full, "crc32_update split matches full");
        let mut h = Crc32Hasher::new();
        h.update(&sample[..split]);
        h.update(&sample[split..]);
        c.check(h.finish() == full, "Crc32Hasher split matches full");
        split += 1;
    }
}

fn check_roundtrip_and_writer(c: &mut Checks) {
    // Empty archive
    let empty: Vec<ArchiveEntry> = Vec::new();
    match roundtrip_verify(&empty) {
        Ok(parsed) => c.check(parsed.len() == 0, "empty archive roundtrip"),
        Err(_) => c.check(false, "empty archive roundtrip"),
    }

    // Single empty file
    let single = vec![ArchiveEntry::new(b"empty.txt".to_vec(), Vec::new())];
    match write_archive(&single) {
        Ok(bytes) => {
            c.check(bytes.len() == (30 + 9 + 0) + (46 + 9) + 22, "single empty exact byte len");
            match parse_archive(&bytes) {
                Ok(parsed) => {
                    c.check(parsed.len() == 1 && parsed[0].name() == b"empty.txt" && parsed[0].data().len() == 0 && parsed[0].crc32() == 0, "single empty parsed");
                }
                Err(_) => c.check(false, "single empty parse"),
            }
        }
        Err(_) => c.check(false, "single empty write"),
    }

    // Duplicate refusal leaves ZipWriter unchanged
    let mut w = ZipWriter::new();
    c.check(w.add(b"dup.txt", b"first").is_ok(), "writer add first");
    let g_before = w.geometry();
    c.check(w.add(b"dup.txt", b"second") == Err(Error::DuplicateEntryName), "writer refuses duplicate");
    let g_after = w.geometry();
    c.check(
        w.count() == 1
            && g_before.entry_count() == g_after.entry_count()
            && g_before.cd_offset() == g_after.cd_offset()
            && g_before.cd_size() == g_after.cd_size()
            && g_before.total_size() == g_after.total_size(),
        "writer unchanged on duplicate refusal",
    );
    let _ = w.finish();

    // Multi-entry binary archive + determinism
    let mb = multi_binary_entries();
    let b1 = match write_archive(&mb) { Ok(b) => b, Err(_) => { c.check(false, "multi_binary write 1"); return; } };
    let b2 = match write_archive(&mb) { Ok(b) => b, Err(_) => { c.check(false, "multi_binary write 2"); return; } };
    c.check(b1 == b2, "multi_binary deterministic");
    match parse_archive(&b1) {
        Ok(parsed) => {
            c.check(parsed.len() == mb.len(), "multi_binary count");
            let mut i: usize = 0;
            while i < mb.len() {
                c.check(parsed[i].name() == mb[i].name() && parsed[i].data() == mb[i].data(), "multi_binary entry match");
                i += 1;
            }
        }
        Err(_) => c.check(false, "multi_binary parse"),
    }

    // Synthetic 1-sheet & 2-sheet XLSX archives
    let x1 = xlsx_entries(1);
    match roundtrip_verify(&x1) {
        Ok(parsed) => c.check(parsed.len() == 6, "synthetic 1-sheet xlsx 6 parts"),
        Err(_) => c.check(false, "synthetic 1-sheet xlsx roundtrip"),
    }
    let x2 = xlsx_entries(2);
    let x2_a = match write_archive(&x2) { Ok(b) => b, Err(_) => { c.check(false, "x2 write 1"); return; } };
    let x2_b = match write_archive(&x2) { Ok(b) => b, Err(_) => { c.check(false, "x2 write 2"); return; } };
    c.check(x2_a == x2_b, "synthetic 2-sheet xlsx deterministic");
    match parse_archive(&x2_a) {
        Ok(parsed) => c.check(parsed.len() == 7, "synthetic 2-sheet xlsx 7 parts"),
        Err(_) => c.check(false, "synthetic 2-sheet xlsx parse"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.len() == 3 && args[1] == "--parse-file" {
        let bytes = match std::fs::read(args[2].as_str()) {
            Ok(b) => b,
            Err(_) => {
                println!("ERR io.read_failed");
                std::process::exit(2);
            }
        };
        match parse_archive(&bytes) {
            Ok(entries) => {
                println!("OK {}", entries.len());
                std::process::exit(0);
            }
            Err(e) => {
                println!("ERR {}", e.code());
                std::process::exit(1);
            }
        }
    }

    if args.len() == 3 && args[1] == "--parse-dump" {
        let bytes = match std::fs::read(args[2].as_str()) {
            Ok(b) => b,
            Err(_) => {
                println!("ERR io.read_failed");
                std::process::exit(2);
            }
        };
        match parse_archive(&bytes) {
            Ok(entries) => {
                println!("OK {}", entries.len());
                let mut i: usize = 0;
                while i < entries.len() {
                    let e = &entries[i];
                    let name_s = match String::from_utf8(e.name().to_vec()) {
                        Ok(s) => s,
                        Err(_) => String::from("?"),
                    };
                    println!("{} {} {}", name_s, e.data().len(), hex32(e.crc32()));
                    i += 1;
                }
                std::process::exit(0);
            }
            Err(e) => {
                println!("ERR {}", e.code());
                std::process::exit(1);
            }
        }
    }

    if args.len() == 3 && args[1] == "--crc-file" {
        let bytes = match std::fs::read(args[2].as_str()) {
            Ok(b) => b,
            Err(_) => {
                println!("ERR io.read_failed");
                std::process::exit(2);
            }
        };
        println!("{}", hex32(crc32(&bytes)));
        std::process::exit(0);
    }

    let mut c = Checks { passed: 0, failed: 0 };

    if args.len() == 3 && args[1] == "--write" {
        let dir = &args[2];
        let empty: Vec<ArchiveEntry> = Vec::new();
        let single = vec![ArchiveEntry::new(b"hello.txt".to_vec(), b"hello world\n".to_vec())];
        write_or_fail(&mut c, &format!("{}/empty.zip", dir), &empty);
        write_or_fail(&mut c, &format!("{}/single.zip", dir), &single);
        write_or_fail(&mut c, &format!("{}/multi_binary.zip", dir), &multi_binary_entries());
        write_or_fail(&mut c, &format!("{}/nested_dirs.zip", dir), &nested_dir_entries());
        write_or_fail(&mut c, &format!("{}/synthetic_1sheet.xlsx", dir), &xlsx_entries(1));
        write_or_fail(&mut c, &format!("{}/synthetic_2sheet.xlsx", dir), &xlsx_entries(2));
        println!("zip32: {} passed, {} failed", c.passed, c.failed);
        if c.failed > 0 {
            std::process::exit(1);
        }
        return;
    }

    check_limits(&mut c);
    check_layout(&mut c);
    check_names(&mut c);
    check_codec(&mut c);
    check_crc(&mut c);
    check_roundtrip_and_writer(&mut c);

    println!("zip32: {} passed, {} failed", c.passed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
