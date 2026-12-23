//! Unproved task 78 local-progress harness. Not proof evidence.
//! Checks empty payload, adjacent entries, truncation, malformed bytes,
//! a wrong next offset, and off-by-one next offsets.

use shed_zip32::error::Error;
use shed_zip32::reader::{parse_archive, payload_readback, ParsedEntry};
use shed_zip32::writer::{write_archive, ArchiveEntry};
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

fn u16_at(buf: &[u8], off: usize) -> u16 {
    (buf[off] as u16) | ((buf[off + 1] as u16) << 8)
}

fn u32_at(buf: &[u8], off: usize) -> u32 {
    (buf[off] as u32)
        | ((buf[off + 1] as u32) << 8)
        | ((buf[off + 2] as u32) << 16)
        | ((buf[off + 3] as u32) << 24)
}

fn put_u32(buf: &mut [u8], off: usize, value: u32) {
    buf[off] = (value & 0xff) as u8;
    buf[off + 1] = ((value >> 8) & 0xff) as u8;
    buf[off + 2] = ((value >> 16) & 0xff) as u8;
    buf[off + 3] = ((value >> 24) & 0xff) as u8;
}

fn cd_offset(buf: &[u8]) -> u32 {
    u32_at(buf, buf.len() - 6)
}

fn second_central_offset_at(buf: &[u8]) -> usize {
    let cd = cd_offset(buf) as usize;
    let name_len = u16_at(buf, cd + 28) as usize;
    cd + 46 + name_len + 42
}

fn expect_code(c: &mut Checks, label: &str, parsed: &Result<Vec<ParsedEntry>, Error>, code: &str) {
    match parsed {
        Err(err) => {
            println!("REFUSE {} code={}", label, err.code());
            c.check(err.code() == code, &format!("{} code", label));
        }
        Ok(_) => c.check(false, &format!("{} accepted", label)),
    }
}

fn check_progress(c: &mut Checks, label: &str, entries: &[ArchiveEntry], bytes: &[u8]) {
    match parse_archive(bytes) {
        Err(err) => c.check(false, &format!("{} parse {}", label, err.code())),
        Ok(out) => {
            c.check(out.len() == entries.len(), &format!("{} count", label));
            if out.len() == 0 {
                c.check(cd_offset(bytes) == 0, &format!("{} empty cd", label));
                return;
            }
            c.check(out[0].local_offset() == 0, &format!("{} first offset", label));
            let mut i = 0;
            while i + 1 < out.len() {
                let end = out[i].local_offset()
                    + 30
                    + out[i].name().len() as u32
                    + out[i].data().len() as u32;
                println!(
                    "ADJ {} i={} end={} next={}",
                    label,
                    i,
                    end,
                    out[i + 1].local_offset()
                );
                c.check(
                    out[i + 1].local_offset() == end,
                    &format!("{} adjacent {}", label, i),
                );
                i += 1;
            }
            let last = out.len() - 1;
            let last_end = out[last].local_offset()
                + 30
                + out[last].name().len() as u32
                + out[last].data().len() as u32;
            println!(
                "LAST {} end={} cd_offset={}",
                label,
                last_end,
                cd_offset(bytes)
            );
            c.check(last_end == cd_offset(bytes), &format!("{} last end", label));
            let mut j = 0;
            while j < entries.len() && j < out.len() {
                c.check(
                    bytes_eq(out[j].name(), entries[j].name()),
                    &format!("{} name {}", label, j),
                );
                c.check(
                    bytes_eq(out[j].data(), entries[j].data()),
                    &format!("{} payload {}", label, j),
                );
                j += 1;
            }
        }
    }
    match payload_readback(entries) {
        Err(err) => c.check(false, &format!("{} readback {}", label, err.code())),
        Ok(out) => c.check(out.len() == entries.len(), &format!("{} readback count", label)),
    }
}

fn write_case(
    c: &mut Checks,
    dir: &str,
    file: &str,
    entries: &[ArchiveEntry],
) -> Option<Vec<u8>> {
    match write_archive(entries) {
        Err(err) => {
            c.check(false, &format!("write {} {}", file, err.code()));
            None
        }
        Ok(bytes) => {
            let path = format!("{}/{}", dir, file);
            match fs::write(&path, &bytes) {
                Ok(()) => c.check(true, &format!("wrote {}", file)),
                Err(_) => c.check(false, &format!("write file {}", file)),
            }
            check_progress(c, file, entries, &bytes);
            Some(bytes)
        }
    }
}

fn main() {
    let mut c = Checks {
        passed: 0,
        failed: 0,
    };
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 {
        println!("usage: zip32_t78 <outdir>");
        std::process::exit(2);
    }
    let dir = &args[1];
    let _ = fs::create_dir_all(dir);

    let empty: [ArchiveEntry; 0] = [];
    write_case(&mut c, dir, "empty.zip", &empty);

    let empty_payload = [ArchiveEntry::new(b"empty.bin".to_vec(), b"".to_vec())];
    write_case(&mut c, dir, "empty-payload.zip", &empty_payload);

    let adjacent = [
        ArchiveEntry::new(b"a.txt".to_vec(), b"one".to_vec()),
        ArchiveEntry::new(b"b.txt".to_vec(), b"two-two".to_vec()),
    ];
    let two = write_case(&mut c, dir, "adjacent.zip", &adjacent);

    let mixed = [
        ArchiveEntry::new(b"a.txt".to_vec(), b"one".to_vec()),
        ArchiveEntry::new(b"empty.bin".to_vec(), b"".to_vec()),
    ];
    write_case(&mut c, dir, "mixed-empty.zip", &mixed);

    let short = [0u8; 10];
    expect_code(&mut c, "truncated-short", &parse_archive(&short), "zip32.truncated");

    if let Some(bytes) = two {
        let mut cut = bytes.clone();
        cut.pop();
        match parse_archive(&cut) {
            Err(err) => {
                println!("REFUSE truncated-tail code={}", err.code());
                c.check(
                    err.code() == "zip32.truncated" || err.code() == "zip32.bad_signature",
                    "truncated-tail refused",
                );
            }
            Ok(_) => c.check(false, "truncated-tail accepted"),
        }

        let mut bad_sig = bytes.clone();
        let sig = bad_sig.len() - 22;
        bad_sig[sig] ^= 0xff;
        expect_code(
            &mut c,
            "malformed-eocd",
            &parse_archive(&bad_sig),
            "zip32.bad_signature",
        );

        let at = second_central_offset_at(&bytes);
        let expected = u32_at(&bytes, at);
        println!("SECOND_OFFSET expected={} at={}", expected, at);
        c.check(expected != 0, "second offset nonzero");

        let mut wrong = bytes.clone();
        put_u32(&mut wrong, at, 0);
        expect_code(
            &mut c,
            "wrong-next-offset",
            &parse_archive(&wrong),
            "zip32.bad_offset",
        );

        let mut plus = bytes.clone();
        put_u32(&mut plus, at, expected + 1);
        expect_code(
            &mut c,
            "off-by-one-plus",
            &parse_archive(&plus),
            "zip32.bad_offset",
        );

        let mut minus = bytes.clone();
        put_u32(&mut minus, at, expected - 1);
        expect_code(
            &mut c,
            "off-by-one-minus",
            &parse_archive(&minus),
            "zip32.bad_offset",
        );
    } else {
        c.check(false, "adjacent archive missing");
    }

    println!("t78: {} passed, {} failed", c.passed, c.failed);
    if c.failed != 0 {
        std::process::exit(1);
    }
}
