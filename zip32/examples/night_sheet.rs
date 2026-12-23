//! Unproved round-5 writer exercise. Synthetic package parts only.
//! This does not check or claim XLSX compliance.

use shed_zip32::crc::crc32;
use shed_zip32::error::Error;
use shed_zip32::reader::parse_archive;
use shed_zip32::writer::{write_archive, ArchiveEntry, ZipWriter};
use std::env;
use std::fs;

struct Checks {
    passed: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
            println!("PASS {}", what);
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
}

fn bytes_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

fn fill(byte: u8, n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        out.push(byte);
        i += 1;
    }
    out
}

fn parts() -> Vec<ArchiveEntry> {
    vec![
        ArchiveEntry::new(
            b"[Content_Types].xml".to_vec(),
            b"<?xml version=\"1.0\"?><Types></Types>".to_vec(),
        ),
        ArchiveEntry::new(
            b"_rels/.rels".to_vec(),
            b"<?xml version=\"1.0\"?><Relationships></Relationships>".to_vec(),
        ),
        ArchiveEntry::new(
            b"xl/workbook.xml".to_vec(),
            b"<?xml version=\"1.0\"?><workbook><sheets><sheet name=\"One\" sheetId=\"1\"/><sheet name=\"Two\" sheetId=\"2\"/></sheets></workbook>".to_vec(),
        ),
        ArchiveEntry::new(
            b"xl/worksheets/sheet1.xml".to_vec(),
            b"<?xml version=\"1.0\"?><worksheet><sheetData><row r=\"1\"><c r=\"A1\"/><c r=\"B1\"></c><c r=\"C1\"><v>1</v></c></row></sheetData></worksheet>".to_vec(),
        ),
        ArchiveEntry::new(
            b"xl/worksheets/sheet2.xml".to_vec(),
            b"<?xml version=\"1.0\"?><worksheet><sheetData><row r=\"1\"><c r=\"A1\"><v>2</v></c></row></sheetData></worksheet>".to_vec(),
        ),
        ArchiveEntry::new(
            b"xl/sharedStrings.xml".to_vec(),
            b"<?xml version=\"1.0\"?><sst><si><t>caf\xc3\xa9</t></si><si><t>\xe6\x9d\xb1\xe4\xba\xac</t></si></sst>".to_vec(),
        ),
        ArchiveEntry::new(b"xl/zeros.bin".to_vec(), b"\x00\x00\x00\x00payload\x00".to_vec()),
    ]
}

fn check_parsed(c: &mut Checks, label: &str, entries: &[ArchiveEntry], bytes: &[u8]) {
    match parse_archive(bytes) {
        Err(err) => c.check(false, &format!("{} parse {}", label, err.code())),
        Ok(out) => {
            c.check(out.len() == entries.len(), &format!("{} count", label));
            let mut i = 0;
            while i < entries.len() && i < out.len() {
                c.check(bytes_eq(out[i].name(), entries[i].name()), &format!("{} name {}", label, i));
                c.check(bytes_eq(out[i].data(), entries[i].data()), &format!("{} payload {}", label, i));
                c.check(out[i].crc32() == crc32(entries[i].data()), &format!("{} crc {}", label, i));
                i += 1;
            }
        }
    }
}

fn write_and_check(c: &mut Checks, dir: &str, file: &str, entries: &[ArchiveEntry]) {
    match write_archive(entries) {
        Err(err) => c.check(false, &format!("write {} {}", file, err.code())),
        Ok(bytes) => {
            let mut w = ZipWriter::new();
            let mut i = 0;
            let mut ok = true;
            while i < entries.len() {
                if w.add(entries[i].name(), entries[i].data()).is_err() {
                    ok = false;
                }
                i += 1;
            }
            let streamed = w.finish();
            c.check(ok && bytes_eq(&bytes, &streamed), &format!("deterministic {}", file));
            let path = format!("{}/{}", dir, file);
            c.check(fs::write(&path, &bytes).is_ok(), &format!("wrote {}", file));
            println!("WROTE {} bytes={} entries={}", file, bytes.len(), entries.len());
            check_parsed(c, file, entries, &bytes);
        }
    }
}

fn name_budget(c: &mut Checks, dir: &str) {
    let under = fill(b'A', 65534);
    let exact = fill(b'A', 65535);
    let over = fill(b'A', 65536);
    let under_entries = [ArchiveEntry::new(under.clone(), b"under".to_vec())];
    let exact_entries = [ArchiveEntry::new(exact.clone(), b"exact".to_vec())];
    write_and_check(c, dir, "name-under.zip", &under_entries);
    write_and_check(c, dir, "name-exact.zip", &exact_entries);
    let mut w = ZipWriter::new();
    match w.add(&over, b"over") {
        Err(err) => {
            println!("REFUSE name-over code={}", err.code());
            c.check(err == Error::NameTooLong && err.code() == "zip32.name_too_long", "name 65536 refused");
            c.check(w.count() == 0, "name refusal unchanged");
        }
        Ok(()) => c.check(false, "name 65536 accepted"),
    }
}

fn entry_budget(c: &mut Checks, dir: &str) {
    let mut entries = Vec::new();
    let mut i: u32 = 0;
    while i < 65533 {
        let name = format!("e{:05}", i).into_bytes();
        entries.push(ArchiveEntry::new(name, b"x".to_vec()));
        i += 1;
    }
    write_and_check(c, dir, "entries-under.zip", &entries);
    entries.push(ArchiveEntry::new(b"e65533".to_vec(), b"x".to_vec()));
    write_and_check(c, dir, "entries-exact.zip", &entries);
    let mut w = ZipWriter::new();
    let mut n: u32 = 0;
    let mut filled = true;
    while n < 65534 {
        let name = format!("e{:05}", n).into_bytes();
        if w.add(&name, b"x").is_err() {
            filled = false;
        }
        n += 1;
    }
    c.check(filled && w.count() == 65534, "filled 65534 entries");
    match w.add(b"e65534", b"x") {
        Err(err) => {
            println!("REFUSE entry-over code={}", err.code());
            c.check(
                err == Error::TooManyEntries && err.code() == "zip32.too_many_entries",
                "entry 65535 refused",
            );
            c.check(w.count() == 65534, "entry refusal unchanged");
        }
        Ok(()) => c.check(false, "entry 65535 accepted"),
    }
}

fn main() {
    let mut c = Checks {
        passed: 0,
        failed: 0,
    };
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 {
        println!("usage: zip32_sheet <outdir>");
        std::process::exit(2);
    }
    let dir = &args[1];
    let _ = fs::create_dir_all(dir);
    let package = parts();
    write_and_check(&mut c, dir, "package.zip", &package);

    let mut unicode_name = ZipWriter::new();
    match unicode_name.add("caf\u{e9}.xml".as_bytes(), b"<t/>") {
        Err(err) => {
            println!("REFUSE unicode-name code={}", err.code());
            c.check(err.code() == "zip32.bad_entry_name", "unicode name refused");
        }
        Ok(()) => c.check(false, "unicode name accepted"),
    }

    name_budget(&mut c, dir);
    entry_budget(&mut c, dir);

    println!("sheet: {} passed, {} failed", c.passed, c.failed);
    if c.failed != 0 {
        std::process::exit(1);
    }
}
