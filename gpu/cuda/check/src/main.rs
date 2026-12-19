// gpu_cuda_check: the CUDA probe through Rattle. Exit 0 pass, 1 fail, 3 no device/driver.
use gpu_cuda::{Buffer, Device, GpuError, Module};
use std::num::MaybeNan;
use std::time::Instant;

fn lcg(s: &mut u32) -> u8 {
    *s = s.wrapping_mul(1664525).wrapping_add(1013904223);
    (*s >> 24) as u8
}

fn fail(msg: &str) -> ! {
    println!("FAIL {}", msg);
    std::process::exit(1)
}

fn expect_err(what: &str, r: Result<(), GpuError>, want: GpuError, bad: &mut u32) {
    match r {
        Err(e) if e == want => {}
        other => { println!("FAIL {}: got {:?}, want {:?}", what, other, want); *bad += 1; }
    }
}

fn f32_bits(v: u8, scale_bits: u32, bias_bits: u32) -> u32 {
    let x: MaybeNan<f32> = MaybeNan::<f32>::new(v as f32);
    let s: MaybeNan<f32> = MaybeNan::<f32>::new(f32::from_bits(scale_bits));
    let b: MaybeNan<f32> = MaybeNan::<f32>::new(f32::from_bits(bias_bits));
    x.mul_add(s, b).to_bits()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let ptx_path = if args.len() > 1 { args[1].clone() } else { String::from("kernels.ptx") };
    let t0 = Instant::now();
    let drv = match gpu_cuda::driver_version() {
        Ok(v) => v,
        Err(e) => { println!("{{\"result\":\"no_driver\",\"error\":\"{:?}\"}}", e); std::process::exit(3) }
    };
    let dev = match Device::open(0) {
        Ok(d) => d,
        Err(GpuError::NoDevice) => { println!("{{\"result\":\"no_device\",\"driver\":{}}}", drv); std::process::exit(3) }
        Err(e) => fail(&format!("open: {:?}", e)),
    };
    let info = match dev.info() { Ok(i) => i, Err(e) => fail(&format!("info: {:?}", e)) };
    let init_ms = t0.elapsed().as_micros() as u64;
    let mut bad: u32 = 0;
    let mut s: u32 = 0x12345678;

    // 1. bounded round trip, 1 MiB
    let n: usize = 1 << 20;
    let mut host = vec![0u8; n];
    for i in 0..n { host[i] = lcg(&mut s); }
    let buf = match dev.alloc(n as u64) { Ok(b) => b, Err(e) => fail(&format!("alloc: {:?}", e)) };
    let t1 = Instant::now();
    if let Err(e) = buf.write(0, &host) { fail(&format!("write: {:?}", e)) }
    let mut back = vec![0u8; n];
    if let Err(e) = buf.read(0, &mut back) { fail(&format!("read: {:?}", e)) }
    let rt_us = t1.elapsed().as_micros() as u64;
    let rt_ok = host == back;
    if !rt_ok { bad += 1; }
    // bounds: past the end, offset overflow, zero-length allowed
    let mut small = vec![0u8; 16];
    expect_err("read past end", buf.read(n as u64 - 8, &mut small), GpuError::Size, &mut bad);
    expect_err("offset overflow", buf.write(u64::MAX, &small), GpuError::Size, &mut bad);
    if buf.read(n as u64, &mut small[0..0]).is_err() { println!("FAIL empty read at end"); bad += 1; }
    if let Err(e) = buf.free() { fail(&format!("free: {:?}", e)) }

    // 2. PTX module
    let mut ptx = match std::fs::read(ptx_path.as_str()) { Ok(p) => p, Err(_) => fail("cannot read ptx") };
    expect_err("ptx without NUL", dev.load_module(&ptx).map(|_| ()), GpuError::Arg, &mut bad);
    ptx.push(0);
    let t2 = Instant::now();
    let m: Module = match dev.load_module(&ptx) { Ok(m) => m, Err(e) => fail(&format!("module: {:?}", e)) };
    let jit_us = t2.elapsed().as_micros() as u64;
    // A PTX ISA no driver supports must come back as the typed Ptx error, not a generic CUDA error.
    let mut future = Vec::new();
    let mut i = 0;
    let key = b".version ";
    while i < ptx.len() {
        if i + key.len() + 3 <= ptx.len() && &ptx[i..i + key.len()] == key {
            future.extend_from_slice(b".version 99.9");
            i += key.len() + 3;
            while i < ptx.len() && ptx[i] != b'\n' { i += 1; }
            continue;
        }
        future.push(ptx[i]);
        i += 1;
    }
    match dev.load_module(&future) {
        Err(GpuError::Ptx(_)) => {}
        other => { println!("FAIL future PTX ISA: {:?}", other.map(|_| ())); bad += 1; }
    }

    // 3. kernels vs CPU oracle; odd width, height and padded stride
    let (w, h, stride): (u32, u32, u32) = (641, 37, 641 * 3 + 7);
    let src_len = (stride as usize) * (h as usize - 1) + (w as usize) * 3;
    let plane = (w as usize) * (h as usize);
    let mut img = vec![0u8; src_len];
    for i in 0..src_len { img[i] = lcg(&mut s); }
    let src = match dev.alloc(src_len as u64) { Ok(b) => b, Err(e) => fail(&format!("alloc src: {:?}", e)) };
    let dst = match dev.alloc((plane * 3 * 4) as u64) { Ok(b) => b, Err(e) => fail(&format!("alloc dst: {:?}", e)) };
    if let Err(e) = src.write(0, &img) { fail(&format!("write img: {:?}", e)) }
    let t3 = Instant::now();
    if let Err(e) = gpu_cuda::bgr_to_chw_rgb_u8(&m, &src, w, h, stride, &dst) { fail(&format!("u8 kernel: {:?}", e)) }
    let k_u8_us = t3.elapsed().as_micros() as u64;
    let mut out = vec![0u8; plane * 3];
    if let Err(e) = dst.read(0, &mut out) { fail(&format!("read u8: {:?}", e)) }
    let mut u8_bad: usize = 0;
    for y in 0..(h as usize) {
        for x in 0..(w as usize) {
            let p = y * (stride as usize) + x * 3;
            let o = y * (w as usize) + x;
            if out[o] != img[p + 2] { u8_bad += 1; }
            if out[plane + o] != img[p + 1] { u8_bad += 1; }
            if out[2 * plane + o] != img[p] { u8_bad += 1; }
        }
    }
    // scale/bias as f32 bits: 1/255/std, -mean/std (ImageNet), f32 bits of 1/255/std and -mean/std (ImageNet)
    let sb: [u32; 6] = [0x3c8c4936, 0x3c8f6ad9, 0x3c8ec7ab, 0xc0078bbd, 0xc0024925, 0xbfe6f809];
    let t4 = Instant::now();
    if let Err(e) = gpu_cuda::bgr_to_chw_rgb_f32(&m, &src, w, h, stride, &sb, &dst) { fail(&format!("f32 kernel: {:?}", e)) }
    let k_f32_us = t4.elapsed().as_micros() as u64;
    let mut outf = vec![0u8; plane * 12];
    if let Err(e) = dst.read(0, &mut outf) { fail(&format!("read f32: {:?}", e)) }
    let mut f32_bad: usize = 0;
    for y in 0..(h as usize) {
        for x in 0..(w as usize) {
            let p = y * (stride as usize) + x * 3;
            let o = y * (w as usize) + x;
            let chans: [(usize, u8); 3] = [(0, img[p + 2]), (1, img[p + 1]), (2, img[p])];
            for (c, v) in chans {
                let at = (c * plane + o) * 4;
                let got = u32::from_le_bytes([outf[at], outf[at + 1], outf[at + 2], outf[at + 3]]);
                if got != f32_bits(v, sb[c], sb[3 + c]) { f32_bad += 1; }
            }
        }
    }
    if u8_bad != 0 || f32_bad != 0 { bad += 1; }

    // 4. invalid inputs refused by the adapter, never launched
    expect_err("empty frame", gpu_cuda::bgr_to_chw_rgb_u8(&m, &src, 0, h, stride, &dst), GpuError::Arg, &mut bad);
    expect_err("stride < 3w", gpu_cuda::bgr_to_chw_rgb_u8(&m, &src, w, h, w * 3 - 1, &dst), GpuError::Arg, &mut bad);
    expect_err("src too small", gpu_cuda::bgr_to_chw_rgb_u8(&m, &src, w, h + 1, stride, &dst), GpuError::Size, &mut bad);
    expect_err("aliasing", gpu_cuda::bgr_to_chw_rgb_u8(&m, &src, w, 1, stride, &src), GpuError::Arg, &mut bad);
    expect_err("scale_bias len", gpu_cuda::bgr_to_chw_rgb_f32(&m, &src, w, h, stride, &sb[0..5], &dst), GpuError::Arg, &mut bad);
    expect_err("forged buffer", Buffer::forged(0xdead_beef, 64).write(0, &small), GpuError::Handle, &mut bad);
    expect_err("zero handle", Buffer::forged(0, 64).write(0, &small), GpuError::Handle, &mut bad);
    expect_err("oversized alloc", dev.alloc(1u64 << 31).map(|_| ()), GpuError::Size, &mut bad);
    expect_err("zero alloc", dev.alloc(0).map(|_| ()), GpuError::Size, &mut bad);
    expect_err("bad ordinal", Device::open(99).map(|_| ()), GpuError::NoDevice, &mut bad);

    // 5. close releases the module and remaining buffers; their ids go stale
    if let Err(e) = dev.close() { fail(&format!("close: {:?}", e)) }
    expect_err("use after close", src.write(0, &small), GpuError::Handle, &mut bad);
    expect_err("dst after close", dst.free(), GpuError::Handle, &mut bad);
    expect_err("forged device", Device::forged(1).close(), GpuError::Handle, &mut bad);

    println!("{{\"result\":\"{}\",\"driver_api_version\":{},\"device\":\"{}\",\"cc\":\"{}.{}\",\"total_mem_mib\":{},\"init_us\":{},\"roundtrip_1mib_us\":{},\"roundtrip_ok\":{},\"ptx_jit_us\":{},\"shape\":[{},{},{}],\"k_u8_call_us\":{},\"u8_mismatch\":{},\"k_f32_call_us\":{},\"f32_bit_mismatch\":{},\"failed_checks\":{}}}",
        if bad == 0 { "pass" } else { "FAIL" }, drv, info.name, info.cc_major, info.cc_minor, info.total_bytes >> 20,
        init_ms, rt_us, rt_ok, jit_us, w, h, stride, k_u8_us, u8_bad, k_f32_us, f32_bad, bad);
    if bad != 0 { std::process::exit(1) }
}
