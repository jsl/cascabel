//! fde_life: Rattle-level lifecycle conformance driver for fcos_native. scripts/cpu-lifecycle.sh links it against the
//! CPU test double (tests/fake/fake_gpu.c) instead of ONNX Runtime and libcuda; it is never linked with a real runtime.
//!   fde_life MODEL PTX FRAMES W H OUT_RETAINED OUT_FRESH       lifecycle checks; writes retained and fresh outputs
//!   fde_life MODEL PTX FRAMES W H --fault open|runtime|cuda [CALL]   with FK_FAIL armed by the caller: typed error
//!   naming CALL (open: CreateSession, runtime: Run by default), then recovery
//! Output files use fde_bench's format (per frame: i32 n, n x (5 f32 bits, i32 label)) for byte comparison with the
//! C lifecycle test. Exit 0 = every check passed.
use fcos_native::{DetError, Detection, Engine};

const TH: u32 = 0x3e800000; // 0.25f32

struct Tally {
    fails: i32,
    total: i32,
}

impl Tally {
    fn check(&mut self, ok: bool, what: &str) {
        self.total += 1;
        if !ok {
            println!("FAIL {}", what);
            self.fails += 1;
        }
    }
}

fn encode(out: &mut Vec<u8>, dets: &Vec<Detection>) {
    out.extend_from_slice(&(dets.len() as i32).to_le_bytes());
    for d in dets.iter() {
        for v in [d.x1, d.y1, d.x2, d.y2, d.score] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&d.label.to_le_bytes());
    }
}

fn runtime_mentions(r: &Result<Vec<Detection>, DetError>, needle: &str) -> bool {
    match r {
        Err(DetError::Runtime(m)) => m.as_str().contains(needle),
        _ => false,
    }
}

fn cuda_mentions(r: &Result<Vec<Detection>, DetError>, needle: &str) -> bool {
    match r {
        Err(DetError::Cuda(m)) => m.as_str().starts_with(needle),
        _ => false,
    }
}

fn fault(model: &str, ptx: &[u8], frame: &[u8], w: i32, h: i32, kind: &str, call: &str) -> i32 {
    let mut t = Tally { fails: 0, total: 0 };
    if kind == "open" {
        // FK_FAIL=<call>:1 (default CreateSession): the first open fails with a typed Runtime error naming the call;
        // the next succeeds.
        let call = if call.is_empty() { "CreateSession" } else { call };
        let first = Engine::open(model, ptx, w, h, 1024);
        let named = match &first {
            Err(DetError::Runtime(m)) => m.as_str().contains(call),
            _ => false,
        };
        t.check(named, &format!("open failure at {} maps to Runtime(message naming it)", call));
        if let Ok(e) = first {
            let _ = e.close();
        }
        match Engine::open(model, ptx, w, h, 1024) {
            Ok(e) => {
                t.check(e.detect(frame, w, h, w * 3, TH).is_ok(), "detect after a failed open");
                t.check(e.close().is_ok(), "close");
            }
            Err(x) => t.check(false, &format!("open after a failed open: {:?}", x)),
        }
    } else {
        // FK_FAIL=<call>:1 (runtime, default Run) or cuLaunchKernel:1 (cuda): the first detect fails, the engine then
        // recovers.
        let call = if call.is_empty() { "Run" } else { call };
        match Engine::open(model, ptx, w, h, 1024) {
            Ok(e) => {
                let first = e.detect(frame, w, h, w * 3, TH);
                if kind == "runtime" {
                    let needle = format!("injected failure in {}", call);
                    t.check(runtime_mentions(&first, needle.as_str()), &format!("{} failure maps to Runtime(message)", call));
                } else {
                    t.check(cuda_mentions(&first, "cuda launch"), "launch failure maps to Cuda(message)");
                }
                let second = e.detect(frame, w, h, w * 3, TH);
                t.check(second.is_ok(), "the engine recovers after a failed detect");
                let mut a: Vec<u8> = Vec::new();
                if let Ok(d) = &second {
                    encode(&mut a, d);
                }
                match Engine::open(model, ptx, w, h, 1024) {
                    Ok(f) => {
                        let mut b: Vec<u8> = Vec::new();
                        if let Ok(d) = f.detect(frame, w, h, w * 3, TH) {
                            encode(&mut b, &d);
                        }
                        t.check(a.len() > 4 && a == b, "output after recovery == a fresh engine's output");
                        t.check(f.close().is_ok(), "close fresh");
                    }
                    Err(x) => t.check(false, &format!("fresh open: {:?}", x)),
                }
                t.check(e.close().is_ok(), "close");
            }
            Err(x) => t.check(false, &format!("open: {:?}", x)),
        }
    }
    t.fails
}

fn lifecycle(model: &str, ptx: &[u8], data: &[u8], w: i32, h: i32, out_ret: &str, out_fresh: &str) -> (i32, i32) {
    let mut t = Tally { fails: 0, total: 0 };
    let fb = (w as usize) * (h as usize) * 3;
    let nf = data.len() / fb;
    t.check(nf > 0, "at least one frame");
    let first = &data[0..fb];

    // Ids that were never issued are refused before any engine work.
    t.check(Engine::forged(0).detect(first, w, h, w * 3, TH).err() == Some(DetError::Handle), "zero id");
    t.check(Engine::forged(0xffff_ffff_ffff).detect(first, w, h, w * 3, TH).err() == Some(DetError::Handle), "forged id");
    t.check(Engine::forged(0).last_timing().is_err(), "timing on a forged id");
    t.check(Engine::forged(0xffff_ffff_ffff).close().err() == Some(DetError::Handle), "close of a forged id");
    // Open refusals.
    let missing = Engine::open("/nonexistent/model.onnx", ptx, w, h, 1024);
    let names_path = match &missing {
        Err(DetError::Runtime(m)) => m.as_str().contains("/nonexistent/model.onnx"),
        _ => false,
    };
    t.check(names_path, "missing model: Runtime(message naming the path)");
    t.check(Engine::open("a\u{0}b", ptx, w, h, 1024).err() == Some(DetError::Arg), "NUL in path");
    t.check(Engine::open(model, ptx, 31, h, 1024).err() == Some(DetError::Arg), "max_w < 32");
    t.check(Engine::open(model, ptx, w, h, 255).err() == Some(DetError::Arg), "gpu_mem_mb < 256");

    // Retained engine over every frame vs a fresh engine per frame.
    let mut ret: Vec<u8> = Vec::new();
    let mut fresh: Vec<u8> = Vec::new();
    let eng = match Engine::open(model, ptx, w, h, 1024) {
        Ok(e) => e,
        Err(x) => {
            t.check(false, &format!("open: {:?}", x));
            return (t.fails, t.total);
        }
    };
    let mut dets_total = 0;
    for i in 0..nf {
        let fr = &data[i * fb..(i + 1) * fb];
        match eng.detect(fr, w, h, w * 3, TH) {
            Ok(d) => {
                dets_total += d.len();
                encode(&mut ret, &d);
            }
            Err(x) => t.check(false, &format!("retained detect {}: {:?}", i, x)),
        }
        match Engine::open(model, ptx, w, h, 1024) {
            Ok(f) => {
                match f.detect(fr, w, h, w * 3, TH) {
                    Ok(d) => encode(&mut fresh, &d),
                    Err(x) => t.check(false, &format!("fresh detect {}: {:?}", i, x)),
                }
                t.check(f.close().is_ok(), "fresh close");
            }
            Err(x) => t.check(false, &format!("fresh open {}: {:?}", i, x)),
        }
    }
    t.check(dets_total > 0, "the synthetic frames yield detections");
    t.check(ret == fresh, "retained == fresh, byte for byte");
    // A second pass on the same engine gives the same bytes again.
    let mut again: Vec<u8> = Vec::new();
    for i in 0..nf {
        if let Ok(d) = eng.detect(&data[i * fb..(i + 1) * fb], w, h, w * 3, TH) {
            encode(&mut again, &d);
        }
    }
    t.check(again == ret, "second retained pass == first");
    if let Ok(tm) = eng.last_timing() {
        t.check(tm.ns[4] >= tm.ns[0] && tm.ns[4] >= tm.ns[1] && tm.ns[4] >= tm.ns[2] && tm.ns[4] >= tm.ns[3], "total >= every stage");
    } else {
        t.check(false, "timing on a live engine");
    }

    // Refusals on a live engine, which stays usable.
    t.check(eng.detect(first, w + 1, h, (w + 1) * 3, TH).err() == Some(DetError::Size), "wider than the engine");
    t.check(eng.detect(&first[0..100], w, h, w * 3, TH).err() == Some(DetError::Size), "short buffer");
    t.check(eng.detect(first, w, h, 10, TH).err() == Some(DetError::Arg), "stride < 3w");
    t.check(eng.detect(first, w, h, w * 3, 0x3f800000).err() == Some(DetError::Arg), "threshold 1.0");
    t.check(eng.detect(first, w, h, w * 3, 0x7fc00000).err() == Some(DetError::Arg), "NaN threshold");
    let mut after: Vec<u8> = Vec::new();
    if let Ok(d) = eng.detect(first, w, h, w * 3, TH) {
        encode(&mut after, &d);
    }
    t.check(ret.len() >= after.len() && after.len() > 4 && ret[0..after.len()] == after[..], "usable after refusals");

    // Row padding is not capacity. This engine was opened at exactly the frame's size; the same rows with 37 bytes of
    // padding after each must give the packed frame's bytes (the engine used to refuse this with Size).
    let row = (w as usize) * 3;
    let mut padded: Vec<u8> = Vec::new();
    for y in 0..(h as usize) {
        padded.extend_from_slice(&first[y * row..(y + 1) * row]);
        if y + 1 < (h as usize) {
            padded.extend_from_slice(&[0xa5u8; 37]);
        }
    }
    let mut strided: Vec<u8> = Vec::new();
    match eng.detect(&padded, w, h, w * 3 + 37, TH) {
        Ok(d) => encode(&mut strided, &d),
        Err(x) => t.check(false, &format!("row-padded frame at the engine's own size: {:?}", x)),
    }
    t.check(strided == after, "row-padded frame == packed frame, byte for byte");
    t.check(eng.detect(&padded[0..padded.len() - 1], w, h, w * 3 + 37, TH).err() == Some(DetError::Size), "padded buffer one byte short");

    // Slot limit: this engine plus three more fill the registry; a fifth open is Limit; closing frees a slot.
    let mut held: Vec<Engine> = Vec::new();
    for _ in 0..3 {
        match Engine::open(model, ptx, 64, 64, 256) {
            Ok(e) => held.push(e),
            Err(x) => t.check(false, &format!("fill slot: {:?}", x)),
        }
    }
    t.check(Engine::open(model, ptx, 64, 64, 256).err() == Some(DetError::Limit), "fifth engine refused with Limit");
    if let Some(e) = held.pop() {
        t.check(e.close().is_ok(), "close one");
    }
    match Engine::open(model, ptx, 64, 64, 256) {
        Ok(e) => held.push(e),
        Err(x) => t.check(false, &format!("reopen after close: {:?}", x)),
    }
    while let Some(e) = held.pop() {
        t.check(e.close().is_ok(), "close held");
    }
    t.check(eng.close().is_ok(), "close retained engine");
    // Use after close and double close do not type-check: Engine::close takes self.

    if let Err(e) = std::fs::write(out_ret, &ret) {
        t.check(false, &format!("write {}: {}", out_ret, e));
    }
    if let Err(e) = std::fs::write(out_fresh, &fresh) {
        t.check(false, &format!("write {}: {}", out_fresh, e));
    }
    (t.fails, t.total)
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 8 {
        eprintln!("usage: fde_life MODEL PTX FRAMES W H OUT_RETAINED OUT_FRESH | MODEL PTX FRAMES W H --fault open|runtime|cuda [CALL]");
        std::process::exit(2);
    }
    let ptx = match std::fs::read(a[2].as_str()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("ptx: {}", e);
            std::process::exit(2);
        }
    };
    let data = match std::fs::read(a[3].as_str()) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("frames: {}", e);
            std::process::exit(2);
        }
    };
    let w: i32 = a[4].parse().unwrap_or(0);
    let h: i32 = a[5].parse().unwrap_or(0);
    let fb = (w as usize) * (h as usize) * 3;
    if w < 32 || h < 32 || data.len() < fb {
        eprintln!("bad frame size or frames file");
        std::process::exit(2);
    }
    if a[6] == "--fault" {
        let call = if a.len() > 8 { a[8].as_str() } else { "" };
        let f = fault(&a[1], &ptx, &data[0..fb], w, h, a[7].as_str(), call);
        println!("{{\"mode\":\"fault-{}\",\"failures\":{}}}", a[7], f);
        std::process::exit(if f == 0 { 0 } else { 1 });
    }
    let (f, t) = lifecycle(&a[1], &ptx, &data, w, h, a[6].as_str(), a[7].as_str());
    println!("{{\"mode\":\"lifecycle\",\"checks\":{},\"failures\":{}}}", t, f);
    std::process::exit(if f == 0 { 0 } else { 1 });
}
