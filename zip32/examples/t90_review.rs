//! Task 90 unproved consumer / refusal harness for the combined review pin.
//! Not proof evidence.

use shed_zip32::error::Error;
use shed_zip32::reader::{parse_archive, ParsedEntry};
use shed_zip32::writer::{write_archive, ArchiveEntry, ZipWriter};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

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

fn write_path(dir: &Path, name: &str, bytes: &[u8]) {
    let p = dir.join(name);
    if let Err(e) = fs::write(&p, bytes) {
        eprintln!("FAIL write {}: {}", name, e);
        process::exit(1);
    }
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

fn expect_write_code(c: &mut Checks, label: &str, written: &Result<Vec<u8>, Error>, code: &str) {
    match written {
        Err(err) => {
            println!("REFUSE {} code={}", label, err.code());
            c.check(err.code() == code, &format!("{} code", label));
        }
        Ok(_) => c.check(false, &format!("{} accepted", label)),
    }
}

fn main() {
    let out_dir = env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    if let Err(e) = fs::create_dir_all(&out_dir) {
        eprintln!("FAIL mkdir: {}", e);
        process::exit(1);
    }
    let mut c = Checks {
        passed: 0,
        failed: 0,
    };

    let empty = match write_archive(&[]) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("FAIL empty write {}", e.code());
            process::exit(1);
        }
    };
    write_path(&out_dir, "empty.zip", &empty);
    match parse_archive(&empty) {
        Ok(out) => {
            c.check(out.is_empty(), "empty.zip count");
            c.check(empty.len() == 22, "empty.zip len 22");
        }
        Err(e) => c.check(false, &format!("empty parse {}", e.code())),
    }

    let entries = [
        ArchiveEntry::new(b"a.txt".to_vec(), b"one".to_vec()),
        ArchiveEntry::new(b"b.txt".to_vec(), b"two-two".to_vec()),
    ];
    let adj = match write_archive(&entries) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("FAIL adjacent write {}", e.code());
            process::exit(1);
        }
    };
    write_path(&out_dir, "adjacent.zip", &adj);
    match parse_archive(&adj) {
        Ok(out) => {
            c.check(out.len() == 2, "adjacent.zip count");
            c.check(
                out[0].name() == b"a.txt" && out[0].data() == b"one",
                "adjacent.zip entry0",
            );
            c.check(
                out[1].name() == b"b.txt" && out[1].data() == b"two-two",
                "adjacent.zip entry1",
            );
            c.check(out[1].local_offset() == 38, "adjacent.zip second offset 38");
        }
        Err(e) => c.check(false, &format!("adjacent parse {}", e.code())),
    }

    let mut zw = ZipWriter::new();
    if let Err(e) = zw.add(b"alpha.txt", b"AAA") {
        eprintln!("FAIL add alpha {}", e.code());
        process::exit(1);
    }
    if let Err(e) = zw.add(b"beta.txt", b"BBBB") {
        eprintln!("FAIL add beta {}", e.code());
        process::exit(1);
    }
    let streamed = zw.finish();
    write_path(&out_dir, "streamed.zip", &streamed);
    match parse_archive(&streamed) {
        Ok(out) => {
            c.check(out.len() == 2, "streamed count");
            c.check(
                out[0].name() == b"alpha.txt" && out[0].local_offset() == 0,
                "streamed alpha@0",
            );
            c.check(
                out[1].name() == b"beta.txt" && out[1].local_offset() == 42,
                "streamed beta@42",
            );
        }
        Err(e) => c.check(false, &format!("stream parse {}", e.code())),
    }

    let path_ok = match write_archive(&[ArchiveEntry::new(
        b"dir/leaf.txt".to_vec(),
        b"leaf".to_vec(),
    )]) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("FAIL path write {}", e.code());
            process::exit(1);
        }
    };
    write_path(&out_dir, "path.zip", &path_ok);
    match parse_archive(&path_ok) {
        Ok(out) => c.check(
            out.len() == 1 && out[0].name() == b"dir/leaf.txt",
            "path.zip name",
        ),
        Err(e) => c.check(false, &format!("path parse {}", e.code())),
    }

    expect_write_code(
        &mut c,
        "utf8-multibyte-name",
        &write_archive(&[ArchiveEntry::new(
            "café.txt".as_bytes().to_vec(),
            b"x".to_vec(),
        )]),
        "zip32.bad_entry_name",
    );
    expect_write_code(
        &mut c,
        "space-name",
        &write_archive(&[ArchiveEntry::new(b"a b.txt".to_vec(), b"x".to_vec())]),
        "zip32.bad_entry_name",
    );
    expect_write_code(
        &mut c,
        "dot-dot-name",
        &write_archive(&[ArchiveEntry::new(b"../x".to_vec(), b"x".to_vec())]),
        "zip32.bad_entry_name",
    );

    let mut crc_mut = adj.clone();
    crc_mut[35] ^= 0xff;
    expect_code(&mut c, "mut-crc", &parse_archive(&crc_mut), "zip32.crc_mismatch");

    expect_code(
        &mut c,
        "truncated-10",
        &parse_archive(&[0u8; 10]),
        "zip32.truncated",
    );

    let mut bad_sig = empty.clone();
    bad_sig[0] ^= 0xff;
    expect_code(
        &mut c,
        "eocd-bad-sig",
        &parse_archive(&bad_sig),
        "zip32.bad_signature",
    );

    // Second central header: cd_offset 80 + first central 46 + name_len 5 = 131.
    let cd1 = 80 + 46 + 5;
    let mut bad_off = adj.clone();
    put_u32(&mut bad_off, cd1 + 42, 0);
    expect_code(
        &mut c,
        "mut-offset",
        &parse_archive(&bad_off),
        "zip32.bad_offset",
    );

    let mut bad_name = adj.clone();
    bad_name[80 + 46] ^= 0x01;
    expect_code(
        &mut c,
        "mut-name",
        &parse_archive(&bad_name),
        "zip32.header_mismatch",
    );

    let mut bad_size = adj.clone();
    // local uncompressed size at +22; also bump compressed at +18 like STORE mismatch path
    put_u32(&mut bad_size, 18, 99);
    expect_code(
        &mut c,
        "mut-local-size",
        &parse_archive(&bad_size),
        "zip32.size_mismatch",
    );

    // Decrease EOCD counts (t84 control); accept the documented refusal set.
    let mut bad_count = adj.clone();
    let count_at = adj.len() - 12;
    put_u16(&mut bad_count, count_at, 1);
    put_u16(&mut bad_count, count_at + 2, 1);
    match parse_archive(&bad_count) {
        Err(err) => {
            println!("REFUSE mut-entry-count code={}", err.code());
            let ok = err.code() == "zip32.unsupported_profile"
                || err.code() == "zip32.trailing_bytes"
                || err.code() == "zip32.bad_offset"
                || err.code() == "zip32.truncated";
            c.check(ok, "mut-entry-count refused");
        }
        Ok(_) => c.check(false, "mut-entry-count accepted"),
    }

    expect_write_code(
        &mut c,
        "dup-name",
        &write_archive(&[
            ArchiveEntry::new(b"same.txt".to_vec(), b"1".to_vec()),
            ArchiveEntry::new(b"same.txt".to_vec(), b"2".to_vec()),
        ]),
        "zip32.duplicate_entry_name",
    );

    let zlen = match write_archive(&[ArchiveEntry::new(b"empty.bin".to_vec(), b"".to_vec())]) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("FAIL zlen write {}", e.code());
            process::exit(1);
        }
    };
    write_path(&out_dir, "empty-payload.zip", &zlen);
    match parse_archive(&zlen) {
        Ok(out) => c.check(
            out.len() == 1 && out[0].data().is_empty() && out[0].local_offset() == 0,
            "empty-payload",
        ),
        Err(e) => c.check(false, &format!("zlen parse {}", e.code())),
    }

    let one = match write_archive(&[ArchiveEntry::new(b"m.txt".to_vec(), b"m".to_vec())]) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("FAIL one write {}", e.code());
            process::exit(1);
        }
    };
    let mut deflated = one.clone();
    put_u16(&mut deflated, 8, 8);
    put_u16(&mut deflated, 36 + 10, 8);
    expect_code(
        &mut c,
        "method-deflate",
        &parse_archive(&deflated),
        "zip32.unsupported_profile",
    );

    write_path(&out_dir, "mut-crc.zip", &crc_mut);
    write_path(&out_dir, "mut-offset.zip", &bad_off);

    let stdlib_adj = out_dir.join("stdlib-adjacent.zip");
    if stdlib_adj.is_file() {
        match fs::read(&stdlib_adj) {
            Ok(bytes) => match parse_archive(&bytes) {
                Ok(out) => {
                    c.check(out.len() == 2, "stdlib-adjacent count");
                    c.check(
                        out[0].name() == b"a.txt" && out[0].data() == b"one",
                        "stdlib-adjacent a.txt",
                    );
                    c.check(
                        out[1].name() == b"b.txt" && out[1].data() == b"two-two",
                        "stdlib-adjacent b.txt",
                    );
                }
                Err(e) => c.check(false, &format!("stdlib-adjacent parse {}", e.code())),
            },
            Err(e) => {
                eprintln!("FAIL read stdlib-adjacent: {}", e);
                process::exit(1);
            }
        }
    }
    let stdlib_utf8 = out_dir.join("stdlib-utf8.zip");
    if stdlib_utf8.is_file() {
        match fs::read(&stdlib_utf8) {
            Ok(bytes) => match parse_archive(&bytes) {
                Err(e) => {
                    let code = e.code();
                    let ok = code == "zip32.bad_entry_name"
                        || code == "zip32.unsupported_profile"
                        || code == "zip32.header_mismatch";
                    c.check(ok, &format!("stdlib-utf8 refused code={}", code));
                }
                Ok(_) => c.check(false, "stdlib-utf8 unexpectedly accepted"),
            },
            Err(e) => {
                eprintln!("FAIL read stdlib-utf8: {}", e);
                process::exit(1);
            }
        }
    }

    println!("t90: {} passed, {} failed", c.passed, c.failed);
    if c.failed != 0 {
        process::exit(1);
    }
}
