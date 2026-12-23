//! Standalone archive-only demo for `shed_zip32`.
//!
//! Uses only `std` and `shed_zip32` (no spreadsheet/XLSX dependencies).
//!
//! Modes:
//!   zip32_demo --self-check   builds, checks refusals, parses back, verifies CRC-32
//!   zip32_demo <output.zip>   writes the deterministic archive to disk and runs self-check

use shed_zip32::crc::{crc32, Crc32Hasher};
use shed_zip32::error::Error;
use shed_zip32::reader::parse_archive;
use shed_zip32::writer::ZipWriter;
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
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
}

fn build_demo_archive(c: &mut Checks) -> Vec<u8> {
    let manifest_name = b"manifest.txt";
    let manifest_data = b"archive=shed_zip32_demo\nformat=store\n";
    let notes_name = b"data/notes.txt";
    let notes_data = b"deterministic ZIP32 STORE demo payload\n";
    let empty_name = b"data/empty.bin";
    let empty_data = b"";

    let mut writer = ZipWriter::new();
    c.check(writer.count() == 0, "initial count is 0");
    let g0 = writer.geometry();
    c.check(g0.entry_count() == 0, "initial geometry entry_count is 0");
    c.check(g0.cd_offset() == 0, "initial geometry cd_offset is 0");
    c.check(g0.cd_size() == 0, "initial geometry cd_size is 0");
    c.check(g0.eocd_offset() == 0, "initial geometry eocd_offset is 0");
    c.check(g0.total_size() == 22, "initial geometry total_size is 22");

    // 1. Add three deterministic STORE entries.
    c.check(writer.add(manifest_name, manifest_data).is_ok(), "add manifest.txt");
    c.check(writer.add(notes_name, notes_data).is_ok(), "add data/notes.txt");
    c.check(writer.add(empty_name, empty_data).is_ok(), "add data/empty.bin");

    let count_before = writer.count();
    let geom_before = writer.geometry();
    c.check(count_before == 3, "count after 3 adds is 3");
    c.check(geom_before.entry_count() == 3, "geometry entry_count is 3");
    c.check(
        geom_before.eocd_offset() == geom_before.cd_offset() + geom_before.cd_size(),
        "geometry eocd_offset matches cd_offset + cd_size",
    );
    c.check(
        geom_before.total_size() == geom_before.eocd_offset() + 22,
        "geometry total_size matches eocd_offset + 22",
    );

    // 2. Refuse an unsafe path and verify writer state is completely unchanged.
    let bad_res = writer.add(b"../escape.txt", b"blocked");
    c.check(bad_res == Err(Error::BadEntryName), "refuse ../escape.txt");
    match bad_res {
        Err(e) => c.check(e.code() == "zip32.bad_entry_name", "bad entry error code"),
        Ok(()) => c.check(false, "expected BadEntryName error"),
    }
    let geom_after_bad = writer.geometry();
    c.check(writer.count() == count_before, "count unchanged after bad_entry_name");
    c.check(
        geom_after_bad.entry_count() == geom_before.entry_count()
            && geom_after_bad.cd_offset() == geom_before.cd_offset()
            && geom_after_bad.cd_size() == geom_before.cd_size()
            && geom_after_bad.eocd_offset() == geom_before.eocd_offset()
            && geom_after_bad.total_size() == geom_before.total_size(),
        "geometry unchanged after bad_entry_name",
    );

    // 3. Refuse a duplicate entry name and verify writer state is completely unchanged.
    let dup_res = writer.add(manifest_name, b"duplicate");
    c.check(dup_res == Err(Error::DuplicateEntryName), "refuse duplicate manifest.txt");
    match dup_res {
        Err(e) => c.check(e.code() == "zip32.duplicate_entry_name", "duplicate entry error code"),
        Ok(()) => c.check(false, "expected DuplicateEntryName error"),
    }
    let geom_after_dup = writer.geometry();
    c.check(writer.count() == count_before, "count unchanged after duplicate_entry_name");
    c.check(
        geom_after_dup.entry_count() == geom_before.entry_count()
            && geom_after_dup.cd_offset() == geom_before.cd_offset()
            && geom_after_dup.cd_size() == geom_before.cd_size()
            && geom_after_dup.eocd_offset() == geom_before.eocd_offset()
            && geom_after_dup.total_size() == geom_before.total_size(),
        "geometry unchanged after duplicate_entry_name",
    );

    // 4. Finish and confirm exact archive length matches geometry.
    let bytes = writer.finish();
    c.check(
        (bytes.len() as u64) == geom_before.total_size(),
        "finished archive length matches geometry.total_size",
    );

    // 5. Parse back and verify every field, offset, payload, and CRC-32 (one-shot + incremental).
    let expected_offsets: [u32; 3] = [
        0,
        (30 + manifest_name.len() + manifest_data.len()) as u32,
        (30 + manifest_name.len() + manifest_data.len() + 30 + notes_name.len() + notes_data.len())
            as u32,
    ];
    let expected_names: [&[u8]; 3] = [manifest_name, notes_name, empty_name];
    let expected_data: [&[u8]; 3] = [manifest_data, notes_data, empty_data];

    match parse_archive(bytes.as_slice()) {
        Err(e) => {
            c.check(false, e.code());
        }
        Ok(parsed) => {
            c.check(parsed.len() == 3, "parsed entry count is 3");
            let mut i: usize = 0;
            while i < parsed.len() && i < 3 {
                let entry = &parsed[i];
                c.check(entry.name() == expected_names[i], "parsed entry name matches");
                c.check(entry.data() == expected_data[i], "parsed entry payload matches");
                c.check(
                    entry.local_offset() == expected_offsets[i],
                    "parsed entry local_offset matches",
                );
                c.check(entry.version_needed() == 20, "parsed version_needed is 20");
                c.check(entry.dos_time() == 0, "parsed dos_time is 0");
                c.check(entry.dos_date() == 33, "parsed dos_date is 33");

                let expected_crc = crc32(expected_data[i]);
                c.check(entry.crc32() == expected_crc, "parsed crc32 matches one-shot crc32");

                // Incremental split CRC-32 check using Crc32Hasher.
                let payload = expected_data[i];
                let mid = payload.len() / 2;
                let mut hasher = Crc32Hasher::new();
                hasher.update(&payload[..mid]);
                hasher.update(&payload[mid..]);
                c.check(
                    hasher.finish() == entry.crc32(),
                    "incremental split Crc32Hasher matches parsed crc32",
                );
                i += 1;
            }
        }
    }

    bytes
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 {
        println!("usage: zip32_demo (--self-check | <output.zip>)");
        std::process::exit(2);
    }
    let mode = args[1].as_str();
    let mut c = Checks { passed: 0, failed: 0 };
    let archive = build_demo_archive(&mut c);

    // Determinism check: building a second archive produces identical bytes.
    let mut c2 = Checks { passed: 0, failed: 0 };
    let archive2 = build_demo_archive(&mut c2);
    c.check(c2.failed == 0, "second archive build checks succeeded");
    c.check(archive == archive2, "archive bytes are deterministic");

    if mode != "--self-check" {
        match fs::write(mode, archive.as_slice()) {
            Ok(()) => c.check(true, "wrote archive to output path"),
            Err(_) => {
                c.check(false, "failed to write archive to output path");
            }
        }
    }

    println!("zip32 demo: {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
