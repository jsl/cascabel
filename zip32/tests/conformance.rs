//! Unproved runtime harness for `scripts/conformance.py` (built as `zip32_conformance`).
//! Its output is test evidence only, not proof evidence.
//!
//! Input files hold records, each a little-endian u32 length followed by that many bytes.
//!
//! Modes:
//!   zip32_conformance corpus FILE       one `parse_archive` result line per record
//!   zip32_conformance write FILE DIR    FILE holds entry sets; writes DIR/<i>.zip for set i

use shed_zip32::error::Error;
use shed_zip32::reader::{parse_archive, ParsedEntry};
use shed_zip32::writer::{write_archive, ArchiveEntry, ZipWriter};

fn hex(b: &[u8]) -> String {
    let digits = b"0123456789abcdef";
    let mut out: Vec<u8> = Vec::new();
    let mut i: usize = 0;
    while i < b.len() {
        out.push(digits[(b[i] >> 4) as usize]);
        out.push(digits[(b[i] & 15) as usize]);
        i += 1;
    }
    match String::from_utf8(out) {
        Ok(s) => s,
        Err(_) => String::from("?"),
    }
}

fn line(r: Result<Vec<ParsedEntry>, Error>) -> String {
    match r {
        Err(e) => format!("ERR {}", e.code()),
        Ok(v) => {
            let mut s = String::from("OK");
            let mut i: usize = 0;
            while i < v.len() {
                let e = &v[i];
                s.push_str(&format!(
                    " {}:{}:{}:{}:{}:{}:{}",
                    hex(e.name()),
                    hex(e.data()),
                    e.crc32(),
                    e.local_offset(),
                    e.version_needed(),
                    e.dos_time(),
                    e.dos_date()
                ));
                i += 1;
            }
            s
        }
    }
}

fn read_u32(b: &[u8], p: usize) -> usize {
    u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]) as usize
}

fn records(path: &str) -> Vec<Vec<u8>> {
    let b = match std::fs::read(path) {
        Ok(b) => b,
        Err(_) => {
            println!("IO read failed");
            std::process::exit(2);
        }
    };
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut p: usize = 0;
    while p < b.len() {
        let n = read_u32(&b, p);
        p += 4;
        out.push(b[p..p + n].to_vec());
        p += n;
    }
    out
}

/// One entry set: u32 count, then per entry u32 name length, name, u32 data length, data.
fn entry_set(b: &[u8]) -> Vec<ArchiveEntry> {
    let count = read_u32(b, 0);
    let mut p: usize = 4;
    let mut out: Vec<ArchiveEntry> = Vec::new();
    let mut i: usize = 0;
    while i < count {
        let n = read_u32(b, p);
        p += 4;
        let name = b[p..p + n].to_vec();
        p += n;
        let d = read_u32(b, p);
        p += 4;
        let data = b[p..p + d].to_vec();
        p += d;
        out.push(ArchiveEntry::new(name, data));
        i += 1;
    }
    out
}

/// `write_archive` and the streaming writer must return the same bytes.
fn write_sets(input: &str, dir: &str) {
    let sets = records(input);
    let mut i: usize = 0;
    while i < sets.len() {
        let entries = entry_set(&sets[i]);
        let whole = match write_archive(&entries) {
            Ok(b) => b,
            Err(e) => {
                println!("ERR {} {}", i, e.code());
                std::process::exit(1);
            }
        };
        let mut w = ZipWriter::new();
        let mut k: usize = 0;
        while k < entries.len() {
            if w.add(entries[k].name(), entries[k].data()).is_err() {
                println!("ERR {} stream add", i);
                std::process::exit(1);
            }
            k += 1;
        }
        if w.finish() != whole {
            println!("ERR {} stream differs from write_archive", i);
            std::process::exit(1);
        }
        if std::fs::write(format!("{}/{}.zip", dir, i), &whole).is_err() {
            println!("IO write failed");
            std::process::exit(2);
        }
        i += 1;
    }
    println!("WROTE {}", sets.len());
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 3 && args[1] == "corpus" {
        let rs = records(&args[2]);
        let mut i: usize = 0;
        while i < rs.len() {
            println!("{}", line(parse_archive(&rs[i])));
            i += 1;
        }
        return;
    }
    if args.len() == 4 && args[1] == "write" {
        write_sets(&args[2], &args[3]);
        return;
    }
    println!("usage: zip32_conformance corpus FILE | write FILE DIR");
    std::process::exit(2);
}
