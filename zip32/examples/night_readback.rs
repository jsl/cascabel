//! Unproved round-4 readback harness. Not proof evidence.
//! Writes deterministic STORE archives and checks parse, names, offsets,
//! payloads, and CRC separately from structural facts.

use shed_zip32::crc::crc32;
use shed_zip32::error::Error;
use shed_zip32::reader::{
    parse_archive, payload_readback, roundtrip_verify, stream_roundtrip, ParsedEntry,
};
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

fn local_len(name: &[u8], data: &[u8]) -> u32 {
    30 + name.len() as u32 + data.len() as u32
}

fn expect_ok(
    c: &mut Checks,
    label: &str,
    entries: &[ArchiveEntry],
    parsed: &Result<Vec<ParsedEntry>, Error>,
) {
    match parsed {
        Err(err) => {
            c.check(false, &format!("{} parse {}", label, err.code()));
        }
        Ok(out) => {
            c.check(out.len() == entries.len(), &format!("{} count", label));
            let mut off: u32 = 0;
            let mut i = 0;
            while i < entries.len() && i < out.len() {
                let name_ok = bytes_eq(out[i].name(), entries[i].name());
                let off_ok = out[i].local_offset() == off;
                let payload_ok = bytes_eq(out[i].data(), entries[i].data());
                let crc_ok = out[i].crc32() == crc32(entries[i].data())
                    && out[i].crc32() == crc32(out[i].data());
                println!(
                    "STRUCT {} i={} name_ok={} offset={} expected_offset={}",
                    label,
                    i,
                    name_ok,
                    out[i].local_offset(),
                    off
                );
                println!(
                    "PAYLOAD {} i={} equal={} len={} crc={} expected_crc={}",
                    label,
                    i,
                    payload_ok,
                    out[i].data().len(),
                    out[i].crc32(),
                    crc32(entries[i].data())
                );
                c.check(name_ok, &format!("{} name {}", label, i));
                c.check(off_ok, &format!("{} offset {}", label, i));
                c.check(payload_ok, &format!("{} payload {}", label, i));
                c.check(crc_ok, &format!("{} crc {}", label, i));
                off += local_len(entries[i].name(), entries[i].data());
                i += 1;
            }
        }
    }
}

fn write_case(c: &mut Checks, dir: &str, file: &str, entries: &[ArchiveEntry]) -> Option<Vec<u8>> {
    match write_archive(entries) {
        Err(err) => {
            c.check(false, &format!("write {} {}", file, err.code()));
            None
        }
        Ok(bytes) => {
            let mut w = ZipWriter::new();
            let mut i = 0;
            while i < entries.len() {
                if w.add(entries[i].name(), entries[i].data()).is_err() {
                    c.check(false, &format!("stream add {} {}", file, i));
                    return None;
                }
                i += 1;
            }
            let streamed = w.finish();
            c.check(bytes_eq(&bytes, &streamed), &format!("deterministic {}", file));
            let path = format!("{}/{}", dir, file);
            match fs::write(&path, &bytes) {
                Ok(()) => c.check(true, &format!("wrote {}", file)),
                Err(_) => c.check(false, &format!("write file {}", file)),
            }
            expect_ok(c, &format!("parse {}", file), entries, &parse_archive(&bytes));
            expect_ok(
                c,
                &format!("roundtrip {}", file),
                entries,
                &roundtrip_verify(entries),
            );
            expect_ok(
                c,
                &format!("stream {}", file),
                entries,
                &stream_roundtrip(entries),
            );
            expect_ok(
                c,
                &format!("payload_readback {}", file),
                entries,
                &payload_readback(entries),
            );
            let mut span_off: usize = 0;
            let mut span_i = 0;
            while span_i < entries.len() {
                let name = entries[span_i].name();
                let data = entries[span_i].data();
                let start = span_off + 30 + name.len();
                let end = start + data.len();
                let span_ok = end <= bytes.len() && bytes_eq(&bytes[start..end], data);
                println!(
                    "SPAN {} i={} start={} end={} len={} equal={}",
                    file,
                    span_i,
                    start,
                    end,
                    data.len(),
                    span_ok
                );
                c.check(span_ok, &format!("span {} {}", file, span_i));
                span_off += 30 + name.len() + data.len();
                span_i += 1;
            }
            Some(bytes)
        }
    }
}

fn refuse(c: &mut Checks, label: &str, name: &[u8]) {
    let mut w = ZipWriter::new();
    match w.add(name, b"x") {
        Err(err) => {
            println!("REFUSE {} code={}", label, err.code());
            c.check(
                err == Error::BadEntryName && err.code() == "zip32.bad_entry_name",
                &format!("refuse {}", label),
            );
            c.check(w.count() == 0, &format!("unchanged {}", label));
        }
        Ok(()) => c.check(false, &format!("accepted {}", label)),
    }
    let entries = [ArchiveEntry::new(name.to_vec(), b"x".to_vec())];
    match write_archive(&entries) {
        Err(err) => c.check(
            err.code() == "zip32.bad_entry_name",
            &format!("write refuse {}", label),
        ),
        Ok(_) => c.check(false, &format!("write accepted {}", label)),
    }
}

fn main() {
    let mut c = Checks {
        passed: 0,
        failed: 0,
    };
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 {
        println!("usage: zip32_readback <outdir>");
        std::process::exit(2);
    }
    let dir = &args[1];
    let _ = fs::create_dir_all(dir);

    let empty: [ArchiveEntry; 0] = [];
    write_case(&mut c, dir, "empty.zip", &empty);

    let one = [ArchiveEntry::new(b"readme.txt".to_vec(), b"one-member".to_vec())];
    write_case(&mut c, dir, "one.zip", &one);

    let multi = [
        ArchiveEntry::new(b"manifest.txt".to_vec(), b"archive=readback\n".to_vec()),
        ArchiveEntry::new(b"data/notes.txt".to_vec(), b"deterministic notes\n".to_vec()),
        ArchiveEntry::new(b"data/empty.bin".to_vec(), b"".to_vec()),
        ArchiveEntry::new(
            b"xl/sharedStrings.xml".to_vec(),
            b"<t>caf\xc3\xa9</t>\x00\x00zeros".to_vec(),
        ),
    ];
    write_case(&mut c, dir, "multi.zip", &multi);

    let two = [
        ArchiveEntry::new(b"a.txt".to_vec(), b"one".to_vec()),
        ArchiveEntry::new(b"empty.bin".to_vec(), b"".to_vec()),
    ];
    write_case(&mut c, dir, "two.zip", &two);

    let supported = [ArchiveEntry::new(
        b"Sheet1!~Name.xml".to_vec(),
        b"printable-ascii-name".to_vec(),
    )];
    write_case(&mut c, dir, "supported-name.zip", &supported);

    refuse(&mut c, "empty-name", b"");
    refuse(&mut c, "dot", b".");
    refuse(&mut c, "dotdot", b"..");
    refuse(&mut c, "dotdot-path", b"../escape.txt");
    refuse(&mut c, "non-ascii", "caf\u{e9}.txt".as_bytes());
    refuse(&mut c, "space", b"bad name.txt");
    refuse(&mut c, "colon", b"bad:name.txt");
    refuse(&mut c, "backslash", b"bad\\name.txt");

    let mut dup = ZipWriter::new();
    c.check(dup.add(b"same.txt", b"a").is_ok(), "dup first add");
    match dup.add(b"same.txt", b"b") {
        Err(err) => {
            println!("REFUSE duplicate code={}", err.code());
            c.check(
                err == Error::DuplicateEntryName && err.code() == "zip32.duplicate_entry_name",
                "refuse duplicate",
            );
            c.check(dup.count() == 1, "duplicate leaves count");
        }
        Ok(()) => c.check(false, "accepted duplicate"),
    }

    println!("readback: {} passed, {} failed", c.passed, c.failed);
    if c.failed != 0 {
        std::process::exit(1);
    }
}
