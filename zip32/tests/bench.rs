//! Throughput benchmark for `shed_zip32` (`crc32`, `write_archive`/`ZipWriter`, `parse_archive`).
//!
//! Usage:
//!   zip32_bench                 runs 1 MiB, 10 MiB, 32 MiB benchmarks
//!   zip32_bench SIZE_MIB OP     runs one benchmark (OP in: crc, write, parse)

use shed_zip32::crc::crc32;
use shed_zip32::reader::parse_archive;
use shed_zip32::writer::ZipWriter;
use std::time::Instant;

fn make_payload(len: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(len);
    let mut x: u32 = 0x2468ace1;
    let mut i: usize = 0;
    while i < len {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        out.push(((x >> 24) ^ (i as u32)) as u8);
        i += 1;
    }
    out
}

fn bench_size(mib: usize, only: &str) {
    let bytes_len = mib * 1024 * 1024;
    let payload = make_payload(bytes_len);

    if only == "all" || only == "crc" {
        let t0 = Instant::now();
        let c = crc32(&payload);
        let ns = t0.elapsed().as_nanos();
        println!("BENCH crc size_bytes={} elapsed_ns={} crc={}", bytes_len, ns, c);
    }

    if only == "all" || only == "write" {
        let t0 = Instant::now();
        let mut w = ZipWriter::new();
        let ok = w.add(b"payload.bin", &payload).is_ok();
        let arch = w.finish();
        let ns = t0.elapsed().as_nanos();
        if !ok {
            println!("ERR write failed for {} MiB", mib);
            std::process::exit(1);
        }
        println!("BENCH write size_bytes={} archive_bytes={} elapsed_ns={}", bytes_len, arch.len(), ns);
    }

    if only == "all" || only == "parse" {
        let mut w = ZipWriter::new();
        if w.add(b"payload.bin", &payload).is_err() {
            println!("ERR setup write failed for {} MiB", mib);
            std::process::exit(1);
        }
        let arch = w.finish();
        let t0 = Instant::now();
        let res = parse_archive(&arch);
        let ns = t0.elapsed().as_nanos();
        match res {
            Ok(parsed) => {
                if parsed.len() != 1 || parsed[0].data().len() != bytes_len {
                    println!("ERR parse mismatch for {} MiB", mib);
                    std::process::exit(1);
                }
                println!("BENCH parse size_bytes={} archive_bytes={} elapsed_ns={}", bytes_len, arch.len(), ns);
            }
            Err(e) => {
                println!("ERR parse failed for {} MiB: {}", mib, e.code());
                std::process::exit(1);
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 3 {
        let mib: usize = match args[1].parse() {
            Ok(n) => n,
            Err(_) => {
                println!("ERR invalid size_mib");
                std::process::exit(2);
            }
        };
        bench_size(mib, args[2].as_str());
        return;
    }
    bench_size(1, "all");
    bench_size(10, "all");
    bench_size(32, "all");
}
