//! Unproved task 84 CD/local agreement harness. Not proof evidence.
//! Positive empty/adjacent archives plus single-field mutations of offset,
//! name, lengths, and EOCD entry count.

use shed_zip32::error::Error;
use shed_zip32::reader::{parse_archive, ParsedEntry};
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

fn put_u16(buf: &mut [u8], off: usize, value: u16) {
    buf[off] = (value & 0xff) as u8;
    buf[off + 1] = ((value >> 8) & 0xff) as u8;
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

fn eocd_count_at(buf: &[u8]) -> usize {
    buf.len() - 12
}

fn first_central_at(buf: &[u8]) -> usize {
    cd_offset(buf) as usize
}

fn second_central_at(buf: &[u8]) -> usize {
    let cd = first_central_at(buf);
    let nlen = u16_at(buf, cd + 28) as usize;
    cd + 46 + nlen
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

fn check_agreement(c: &mut Checks, label: &str, entries: &[ArchiveEntry], bytes: &[u8]) {
    match parse_archive(bytes) {
        Err(err) => c.check(false, &format!("{} parse {}", label, err.code())),
        Ok(out) => {
            c.check(out.len() == entries.len(), &format!("{} count", label));
            let mut i = 0;
            let mut local: u32 = 0;
            let mut cd = first_central_at(bytes);
            while i < out.len() {
                let ch_off = u32_at(bytes, cd + 42);
                let ch_crc = u32_at(bytes, cd + 16);
                let ch_size = u32_at(bytes, cd + 20);
                let ch_nlen = u16_at(bytes, cd + 28) as usize;
                let lh_crc = u32_at(bytes, local as usize + 14);
                let lh_size = u32_at(bytes, local as usize + 18);
                let lh_nlen = u16_at(bytes, local as usize + 26) as usize;
                let cd_name = &bytes[cd + 46..cd + 46 + ch_nlen];
                let loc_name = &bytes[local as usize + 30..local as usize + 30 + lh_nlen];
                println!(
                    "AGREE {} i={} ch_off={} local={} name_eq={} size_eq={} crc_eq={}",
                    label,
                    i,
                    ch_off,
                    local,
                    bytes_eq(cd_name, loc_name),
                    ch_size == lh_size,
                    ch_crc == lh_crc
                );
                c.check(ch_off == local, &format!("{} offset {}", label, i));
                c.check(out[i].local_offset() == local, &format!("{} recovered offset {}", label, i));
                c.check(bytes_eq(cd_name, loc_name), &format!("{} name {}", label, i));
                c.check(ch_size == lh_size, &format!("{} size {}", label, i));
                c.check(ch_nlen == lh_nlen, &format!("{} name_len {}", label, i));
                c.check(ch_crc == lh_crc, &format!("{} crc {}", label, i));
                c.check(
                    bytes_eq(out[i].name(), entries[i].name()),
                    &format!("{} recovered name {}", label, i),
                );
                c.check(
                    bytes_eq(out[i].data(), entries[i].data()),
                    &format!("{} recovered payload {}", label, i),
                );
                local = local + 30 + lh_nlen as u32 + lh_size;
                cd = cd + 46 + ch_nlen;
                i += 1;
            }
            if out.len() > 0 {
                c.check(local == cd_offset(bytes), &format!("{} last end", label));
            }
        }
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
            check_agreement(c, file, entries, &bytes);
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
        println!("usage: zip32_t84 <outdir>");
        std::process::exit(2);
    }
    let dir = &args[1];
    let _ = fs::create_dir_all(dir);

    let empty: [ArchiveEntry; 0] = [];
    write_case(&mut c, dir, "empty.zip", &empty);

    let adjacent = [
        ArchiveEntry::new(b"a.txt".to_vec(), b"one".to_vec()),
        ArchiveEntry::new(b"b.txt".to_vec(), b"two-two".to_vec()),
    ];
    let two = write_case(&mut c, dir, "adjacent.zip", &adjacent);

    if let Some(bytes) = two {
        let cd0 = first_central_at(&bytes);
        let cd1 = second_central_at(&bytes);
        let expected1 = u32_at(&bytes, cd1 + 42);
        println!("WITNESS cd0={} cd1={} second_offset={}", cd0, cd1, expected1);
        c.check(expected1 != 0, "nonvacuous second offset");

        let mut bad_off = bytes.clone();
        put_u32(&mut bad_off, cd1 + 42, 0);
        expect_code(
            &mut c,
            "mut-offset",
            &parse_archive(&bad_off),
            "zip32.bad_offset",
        );

        let mut bad_name = bytes.clone();
        let nlen = u16_at(&bytes, cd0 + 28) as usize;
        if nlen > 0 {
            bad_name[cd0 + 46] ^= 0x01;
        }
        expect_code(
            &mut c,
            "mut-name",
            &parse_archive(&bad_name),
            "zip32.header_mismatch",
        );

        let mut bad_len = bytes.clone();
        let lh_nlen = u16_at(&bytes, 26);
        put_u16(&mut bad_len, 26, lh_nlen + 1);
        expect_code(
            &mut c,
            "mut-local-name-len",
            &parse_archive(&bad_len),
            "zip32.header_mismatch",
        );

        let mut bad_size = bytes.clone();
        let lh_size = u32_at(&bytes, 18);
        put_u32(&mut bad_size, 18, lh_size + 1);
        expect_code(
            &mut c,
            "mut-local-size",
            &parse_archive(&bad_size),
            "zip32.size_mismatch",
        );

        let mut bad_count = bytes.clone();
        let count_at = eocd_count_at(&bytes);
        put_u16(&mut bad_count, count_at, 1);
        put_u16(&mut bad_count, count_at + 2, 1);
        match parse_archive(&bad_count) {
            Err(err) => {
                println!("REFUSE mut-entry-count code={}", err.code());
                c.check(
                    err.code() == "zip32.unsupported_profile"
                        || err.code() == "zip32.trailing_bytes"
                        || err.code() == "zip32.bad_offset"
                        || err.code() == "zip32.truncated",
                    "mut-entry-count refused",
                );
            }
            Ok(_) => c.check(false, "mut-entry-count accepted"),
        }
    } else {
        c.check(false, "adjacent archive missing");
    }

    println!("t84: {} passed, {} failed", c.passed, c.failed);
    if c.failed != 0 {
        std::process::exit(1);
    }
}
