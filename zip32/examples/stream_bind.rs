//! Unproved stream binding harness. Not proof evidence.
//! Streams two distinct synthetic names, then cross-checks parsed names and
//! offsets against the local and central headers of the finished bytes.

use shed_zip32::reader::parse_archive;
use shed_zip32::writer::ZipWriter;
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

fn u16_at(bytes: &[u8], off: usize) -> u16 {
    (bytes[off] as u16) | ((bytes[off + 1] as u16) << 8)
}

fn u32_at(bytes: &[u8], off: usize) -> u32 {
    (bytes[off] as u32)
        | ((bytes[off + 1] as u32) << 8)
        | ((bytes[off + 2] as u32) << 16)
        | ((bytes[off + 3] as u32) << 24)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 {
        println!("usage: zip32_bind <outdir>");
        std::process::exit(2);
    }
    let dir = &args[1];
    let _ = fs::create_dir_all(dir);

    let first_name = b"alpha.txt";
    let first_data = b"one";
    let second_name = b"beta.txt";
    let second_data = b"two-two";

    let mut writer = ZipWriter::new();
    if writer.add(first_name, first_data).is_err() || writer.add(second_name, second_data).is_err() {
        println!("FAIL stream add");
        std::process::exit(1);
    }
    let bytes = writer.finish();
    let path = format!("{}/stream-two.zip", dir);
    if fs::write(&path, &bytes).is_err() {
        println!("FAIL write stream-two.zip");
        std::process::exit(1);
    }

    let mut failed = 0;
    let parsed = match parse_archive(&bytes) {
        Ok(entries) => entries,
        Err(err) => {
            println!("FAIL parse {}", err.code());
            std::process::exit(1);
        }
    };
    if parsed.len() != 2 {
        println!("FAIL count {}", parsed.len());
        failed += 1;
    }

    let expect_off1 = 30 + first_name.len() as u32 + first_data.len() as u32;
    let checks = [
        (0usize, first_name.as_slice(), 0u32),
        (1usize, second_name.as_slice(), expect_off1),
    ];
    let mut i = 0;
    while i < checks.len() && i < parsed.len() {
        let (idx, name, off) = checks[i];
        let name_ok = bytes_eq(parsed[idx].name(), name);
        let off_ok = parsed[idx].local_offset() == off;
        println!(
            "BIND i={} name_ok={} offset={} expected_offset={}",
            idx,
            name_ok,
            parsed[idx].local_offset(),
            off
        );
        if !name_ok || !off_ok {
            failed += 1;
        }
        let at = off as usize;
        if at + 30 > bytes.len() {
            println!("FAIL local bounds {}", idx);
            failed += 1;
        } else {
            let nlen = u16_at(&bytes, at + 26) as usize;
            let local_name = &bytes[at + 30..at + 30 + nlen];
            let local_ok = bytes_eq(local_name, name);
            println!("LOCAL i={} name_ok={}", idx, local_ok);
            if !local_ok {
                failed += 1;
            }
        }
        i += 1;
    }

    if bytes.len() < 22 {
        println!("FAIL short archive");
        std::process::exit(1);
    }
    let cd = u32_at(&bytes, bytes.len() - 6) as usize;
    let mut pos = cd;
    let mut walk = 0;
    while walk < 2 {
        let nlen = u16_at(&bytes, pos + 28) as usize;
        let coff = u32_at(&bytes, pos + 42);
        let cname = &bytes[pos + 46..pos + 46 + nlen];
        let (name, off) = if walk == 0 {
            (first_name.as_slice(), 0u32)
        } else {
            (second_name.as_slice(), expect_off1)
        };
        let ok = bytes_eq(cname, name) && coff == off;
        println!(
            "CENTRAL i={} name_ok={} offset={} expected_offset={}",
            walk,
            bytes_eq(cname, name),
            coff,
            off
        );
        if !ok {
            failed += 1;
        }
        pos += 46 + nlen;
        walk += 1;
    }

    if bytes_eq(first_name, second_name) {
        println!("FAIL names not distinct");
        failed += 1;
    } else {
        println!("DISTINCT names");
    }

    println!("bind failed={}", failed);
    if failed != 0 {
        std::process::exit(1);
    }
}
