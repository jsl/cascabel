//! Unproved t91 lookup / CRC / error-code harness. Not proof evidence.

use shed_zip32::crc::{crc32, crc32_concat, crc32_hasher_split, Crc32Hasher};
use shed_zip32::error::Error;
use shed_zip32::reader::{
    contains_name, find_index, get_name, get_written, lookup_archive, lookup_written, parse_archive,
    parsed_names, payload_by_name,
};
use shed_zip32::writer::{write_archive, ArchiveEntry};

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

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };

    c.check(Error::TooLarge.code() == "zip32.too_large", "error code too_large");
    c.check(Error::BadOffset.code() == "zip32.bad_offset", "error code bad_offset");
    c.check(Error::DuplicateEntryName.code() == "zip32.duplicate_entry_name", "error code duplicate");

    let left = b"alpha";
    let right = b"beta-bytes";
    let mut joined = left.to_vec();
    joined.extend_from_slice(right);
    let concat = crc32_concat(left, right);
    let hashed = crc32_hasher_split(left, right);
    let whole = crc32(&joined);
    c.check(concat == whole, "crc32_concat matches crc32 of concatenation");
    c.check(hashed == whole, "crc32_hasher_split matches crc32 of concatenation");
    c.check(crc32_concat(b"", b"") == 0, "crc32_concat empty");

    let mut hasher = Crc32Hasher::new();
    c.check(hasher.finish() == 0, "hasher new finish is empty crc");
    hasher.update(b"alpha");
    hasher.update(b"");
    hasher.update(b"beta-bytes");
    hasher.update(b"!");
    let mut fed = b"alpha".to_vec();
    fed.extend_from_slice(b"beta-bytes");
    fed.push(b'!');
    c.check(hasher.finish() == crc32(&fed), "hasher finish matches crc of bytes fed so far");

    let entries = [
        ArchiveEntry::new(b"alpha.txt".to_vec(), b"one".to_vec()),
        ArchiveEntry::new(b"beta.txt".to_vec(), b"two-two".to_vec()),
    ];
    let bytes = match write_archive(&entries) {
        Ok(b) => b,
        Err(err) => {
            println!("FAIL write {}", err.code());
            std::process::exit(1);
        }
    };
    let parsed = match parse_archive(&bytes) {
        Ok(es) => es,
        Err(err) => {
            println!("FAIL parse {}", err.code());
            std::process::exit(1);
        }
    };
    let names = parsed_names(parsed.as_slice());
    c.check(names.len() == 2, "parsed_names length");
    c.check(names[0].as_slice() == b"alpha.txt", "parsed_names first");
    c.check(names[1].as_slice() == b"beta.txt", "parsed_names second");

    c.check(find_index(parsed.as_slice(), b"alpha.txt") == Some(0), "find_index first hit");
    c.check(find_index(parsed.as_slice(), b"beta.txt") == Some(1), "find_index second hit");
    c.check(find_index(parsed.as_slice(), b"missing.txt") == None, "find_index miss");

    match lookup_archive(&bytes, b"beta.txt") {
        Ok(Some(1)) => c.check(true, "lookup_archive second hit"),
        Ok(other) => {
            println!("FAIL lookup hit {:?}", other);
            c.check(false, "lookup_archive second hit");
        }
        Err(err) => {
            println!("FAIL lookup hit {}", err.code());
            c.check(false, "lookup_archive second hit");
        }
    }
    match lookup_archive(&bytes, b"nope.txt") {
        Ok(None) => c.check(true, "lookup_archive miss"),
        Ok(other) => {
            println!("FAIL lookup miss {:?}", other);
            c.check(false, "lookup_archive miss");
        }
        Err(err) => {
            println!("FAIL lookup miss {}", err.code());
            c.check(false, "lookup_archive miss");
        }
    }
    match lookup_archive(&[0u8; 8], b"alpha.txt") {
        Err(err) => {
            println!("REFUSE truncated code={}", err.code());
            c.check(err.code() == "zip32.truncated", "lookup_archive truncated");
        }
        Ok(_) => c.check(false, "lookup_archive truncated accepted"),
    }

    c.check(contains_name(parsed.as_slice(), b"alpha.txt"), "contains_name hit");
    c.check(!contains_name(parsed.as_slice(), b"missing.txt"), "contains_name miss");

    match payload_by_name(parsed.as_slice(), b"beta.txt") {
        Some(payload) => c.check(payload.as_slice() == b"two-two", "payload_by_name hit"),
        None => c.check(false, "payload_by_name hit"),
    }
    c.check(
        payload_by_name(parsed.as_slice(), b"missing.txt").is_none(),
        "payload_by_name miss",
    );

    match lookup_written(&entries, b"beta.txt") {
        Ok(Some(1)) => c.check(true, "lookup_written second hit"),
        Ok(other) => {
            println!("FAIL lookup_written hit {:?}", other);
            c.check(false, "lookup_written second hit");
        }
        Err(err) => {
            println!("FAIL lookup_written hit {}", err.code());
            c.check(false, "lookup_written second hit");
        }
    }
    match lookup_written(&entries, b"missing.txt") {
        Ok(None) => c.check(true, "lookup_written miss"),
        Ok(other) => {
            println!("FAIL lookup_written miss {:?}", other);
            c.check(false, "lookup_written miss");
        }
        Err(err) => {
            println!("FAIL lookup_written miss {}", err.code());
            c.check(false, "lookup_written miss");
        }
    }
    match get_name(parsed.as_slice(), b"beta.txt") {
        Some(entry) => {
            c.check(entry.name() == b"beta.txt", "get_name name");
            c.check(entry.data() == b"two-two", "get_name payload");
            c.check(entry.crc32() == crc32(b"two-two"), "get_name crc");
        }
        None => c.check(false, "get_name hit"),
    }
    c.check(get_name(parsed.as_slice(), b"missing.txt").is_none(), "get_name miss");

    match get_written(&entries, b"alpha.txt") {
        Ok(Some(entry)) => {
            c.check(entry.name() == b"alpha.txt", "get_written name");
            c.check(entry.data() == b"one", "get_written payload");
            c.check(entry.crc32() == crc32(b"one"), "get_written crc");
        }
        Ok(None) => c.check(false, "get_written hit"),
        Err(err) => {
            println!("FAIL get_written hit {}", err.code());
            c.check(false, "get_written hit");
        }
    }
    match get_written(&entries, b"missing.txt") {
        Ok(None) => c.check(true, "get_written miss"),
        Ok(Some(_)) => c.check(false, "get_written miss"),
        Err(err) => {
            println!("FAIL get_written miss {}", err.code());
            c.check(false, "get_written miss");
        }
    }

    let bad = [ArchiveEntry::new(b"../escape".to_vec(), b"x".to_vec())];
    match lookup_written(&bad, b"../escape") {
        Err(err) => {
            println!("REFUSE lookup_written bad name code={}", err.code());
            c.check(err.code() == "zip32.bad_entry_name", "lookup_written bad name");
        }
        Ok(_) => c.check(false, "lookup_written bad name accepted"),
    }
    match get_written(&bad, b"../escape") {
        Err(err) => {
            println!("REFUSE get_written bad name code={}", err.code());
            c.check(err.code() == "zip32.bad_entry_name", "get_written bad name");
        }
        Ok(_) => c.check(false, "get_written bad name accepted"),
    }

    println!("t91 lookup checks: {} passed, {} failed", c.passed, c.failed);
    if c.failed != 0 {
        std::process::exit(1);
    }
}
