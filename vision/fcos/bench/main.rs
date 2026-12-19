//! fde_d: the native FCOS engine driven directly from Rattle (no interpreter, no IPC); a parity and timing bench.
//!   fde_d MODEL.onnx KERNELS.ptx FRAMES.u8 W H THRESH_BITS_HEX OUT.bin [--misuse]
//! OUT.bin has fde_bench's format (per frame: i32 n, n x (5 f32, i32 label)) so the two can be byte-compared.
use std::io::Read;
use std::time::Instant;
use fcos_native::{DetError, Engine};

fn misuse(model: &str, ptx: &[u8]) -> i32 {
    let mut fails = 0;
    let mut check = |ok: bool, what: &str| {
        if !ok {
            println!("FAIL {}", what);
            fails += 1;
        }
    };
    check(Engine::forged(0).detect(&[0u8; 30], 10, 1, 30, 0x3e800000).err() == Some(DetError::Handle), "zero handle");
    check(Engine::forged(0xdead_beef).detect(&[0u8; 30], 10, 1, 30, 0x3e800000).err() == Some(DetError::Handle), "forged handle");
    check(Engine::open("/nonexistent.onnx", ptx, 64, 64, 256).is_err(), "missing model refused");
    check(Engine::open("a\u{0}b", ptx, 64, 64, 256).err() == Some(DetError::Arg), "NUL in path refused");
    match Engine::open(model, ptx, 64, 64, 512) {
        Ok(e) => {
            let frame = vec![0u8; 64 * 64 * 3];
            check(e.detect(&frame, 64, 64, 64 * 3, 0x3e800000).is_ok(), "valid small frame");
            check(e.detect(&frame, 65, 64, 65 * 3, 0x3e800000).err() == Some(DetError::Size), "frame wider than engine");
            check(e.detect(&frame[..100], 64, 64, 64 * 3, 0x3e800000).err() == Some(DetError::Size), "short buffer");
            check(e.detect(&frame, 64, 64, 10, 0x3e800000).err() == Some(DetError::Arg), "stride < 3w");
            check(e.detect(&frame, 64, 64, 64 * 3, 0x3f800000).err() == Some(DetError::Arg), "threshold 1.0 refused");
            check(e.detect(&frame, 64, 64, 64 * 3, 0x7fc00000).err() == Some(DetError::Arg), "NaN threshold refused");
            let id_copy = Engine::forged(0);
            let _ = id_copy;
            check(e.close().is_ok(), "close");
        }
        Err(x) => check(false, &format!("open small engine: {:?}", x)),
    }
    fails
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 8 {
        eprintln!("usage: fde_d MODEL PTX FRAMES W H THRESH_BITS_HEX OUT [--misuse]");
        std::process::exit(2);
    }
    let ptx = match std::fs::read(a[2].as_str()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("ptx: {}", e);
            std::process::exit(2);
        }
    };
    if a.iter().any(|x| x == "--misuse") {
        let f = misuse(&a[1], &ptx);
        println!("{{\"misuse_failures\":{}}}", f);
        std::process::exit(if f == 0 { 0 } else { 1 });
    }
    let w: i32 = a[4].parse().unwrap_or(0);
    let h: i32 = a[5].parse().unwrap_or(0);
    let th = u32::from_str_radix(a[6].trim_start_matches("0x"), 16).unwrap_or(0x3e800000);
    let t_open = Instant::now();
    let eng = match Engine::open(&a[1], &ptx, w, h, 4096) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("open: {:?}", e);
            std::process::exit(1);
        }
    };
    eprintln!("{{\"fde_d\":\"ready\",\"open_ms\":{}}}", t_open.elapsed().as_millis());
    let mut file = match std::fs::File::open(a[3].as_str()) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("frames: {}", e);
            std::process::exit(2);
        }
    };
    let fb = (w as usize) * (h as usize) * 3;
    let mut frame = vec![0u8; fb];
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0;
    loop {
        let mut got = 0;
        while got < fb {
            match file.read(&mut frame[got..]) {
                Ok(0) => break,
                Ok(k) => got += k,
                Err(e) => {
                    eprintln!("read: {}", e);
                    std::process::exit(2);
                }
            }
        }
        if got < fb {
            break;
        }
        let t0 = Instant::now();
        let dets = match eng.detect(&frame, w, h, w * 3, th) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("frame {}: {:?}", i, e);
                std::process::exit(1);
            }
        };
        let wall_ns = t0.elapsed().as_nanos();
        let t = eng.last_timing().map(|t| t.ns).unwrap_or([0; 5]);
        println!(
            "{{\"i\":{},\"n\":{},\"engine_total_ns\":{},\"ort_ns\":{},\"rattle_call_ns\":{}}}",
            i,
            dets.len(),
            t[4],
            t[2],
            wall_ns
        );
        out.extend_from_slice(&(dets.len() as i32).to_le_bytes());
        for d in dets.iter() {
            for v in [d.x1, d.y1, d.x2, d.y2, d.score] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.extend_from_slice(&d.label.to_le_bytes());
        }
        i += 1;
    }
    if let Err(e) = std::fs::write(a[7].as_str(), &out) {
        eprintln!("write: {}", e);
        std::process::exit(2);
    }
    let _ = eng.close();
}
