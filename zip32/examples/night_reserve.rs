//! Unproved reserve: prefix partitions checked by parse, roundtrip, and stream.
//! Not proof evidence.

use shed_zip32::reader::{parse_archive, roundtrip_verify, stream_roundtrip, ParsedEntry};
use shed_zip32::writer::{write_archive, ArchiveEntry};
use std::env;
use std::fs;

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

fn same(a: &ParsedEntry, b: &ParsedEntry) -> bool {
    bytes_eq(a.name(), b.name())
        && bytes_eq(a.data(), b.data())
        && a.crc32() == b.crc32()
        && a.local_offset() == b.local_offset()
}

fn agree(label: &str, entries: &[ArchiveEntry]) -> bool {
    let bytes = match write_archive(entries) {
        Ok(b) => b,
        Err(err) => {
            println!("FAIL {} write {}", label, err.code());
            return false;
        }
    };
    let parsed = parse_archive(&bytes);
    let round = roundtrip_verify(entries);
    let stream = stream_roundtrip(entries);
    match (parsed, round, stream) {
        (Ok(p), Ok(r), Ok(s)) => {
            if p.len() != entries.len() || r.len() != p.len() || s.len() != p.len() {
                println!("FAIL {} count", label);
                return false;
            }
            let mut i = 0;
            while i < p.len() {
                if !same(&p[i], &r[i]) || !same(&p[i], &s[i]) {
                    println!("FAIL {} entry {}", label, i);
                    return false;
                }
                if !bytes_eq(p[i].name(), entries[i].name()) || !bytes_eq(p[i].data(), entries[i].data()) {
                    println!("FAIL {} payload {}", label, i);
                    return false;
                }
                i += 1;
            }
            println!("PASS {} entries={} bytes={}", label, entries.len(), bytes.len());
            true
        }
        (p, r, s) => {
            println!(
                "FAIL {} parse_ok={} round_ok={} stream_ok={}",
                label,
                p.is_ok(),
                r.is_ok(),
                s.is_ok()
            );
            false
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 {
        println!("usage: zip32_reserve <package.zip parent unused>");
        std::process::exit(2);
    }
    let _ = fs::metadata(&args[1]);
    let all = [
        ArchiveEntry::new(b"[Content_Types].xml".to_vec(), b"<?xml version=\"1.0\"?><Types></Types>".to_vec()),
        ArchiveEntry::new(b"_rels/.rels".to_vec(), b"<?xml version=\"1.0\"?><Relationships></Relationships>".to_vec()),
        ArchiveEntry::new(b"xl/workbook.xml".to_vec(), b"<workbook/>".to_vec()),
        ArchiveEntry::new(b"xl/worksheets/sheet1.xml".to_vec(), b"<worksheet/>".to_vec()),
        ArchiveEntry::new(b"xl/worksheets/sheet2.xml".to_vec(), b"<worksheet n=\"2\"/>".to_vec()),
        ArchiveEntry::new(b"xl/sharedStrings.xml".to_vec(), b"<t>caf\xc3\xa9</t>".to_vec()),
        ArchiveEntry::new(b"xl/zeros.bin".to_vec(), b"\x00\x00".to_vec()),
    ];
    let mut failed = 0;
    let mut n = 0;
    while n <= all.len() {
        let prefix = &all[..n];
        if !agree(&format!("prefix-{}", n), prefix) {
            failed += 1;
        }
        n += 1;
    }
    // Two-entry archive is the smallest layout where a zero central offset is observable.
    let two = [
        ArchiveEntry::new(b"a.txt".to_vec(), b"one".to_vec()),
        ArchiveEntry::new(b"b.txt".to_vec(), b"two".to_vec()),
    ];
    if !agree("two-entry", &two) {
        failed += 1;
    }
    if let Ok(bytes) = write_archive(&two) {
        let path = format!("{}/two.zip", args[1]);
        let _ = fs::write(path, bytes);
    }
    println!("reserve failed={}", failed);
    if failed != 0 {
        std::process::exit(1);
    }
}
