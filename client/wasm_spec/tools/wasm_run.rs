// wasm_run FILE EXPORT [ARG…] [--write AT HEX] [--dump AT LEN] [--fuel N] [--then EXPORT [ARG…] …]
//
// Instantiates FILE with the reference interpreter of crate `wasm_spec` and calls EXPORT.
//   ARG          i32:N or i64:N, N in decimal, negative for two's complement
//   --write AT HEX   write bytes into memory BEFORE the call of its group
//   --dump AT LEN    print memory[AT .. AT+LEN) in hex AFTER the call of its group
//   --fuel N     instructions each call may execute (default 1000000000)
//   --then EXPORT [ARG…]   another call on the same instance (an extension of §9.1's usage,
//                so a test can show the instance still usable after a trap); --write and
//                --dump after it belong to it.
// Prints one block per call:
//   call EXPORT: returned i32:7 i64:15      (values as unsigned decimals)
//   call EXPORT: trapped Unreachable|OutOfBounds|DivideByZero|Overflow
//   call EXPORT: out-of-fuel | no-such-export | bad-arguments
//   dump AT LEN: HEX
//   executed: N        (instructions run by this call)
// Exit 0 when every call ran (whatever its outcome); 1 when the module does not decode,
// validate or instantiate, or a --write is out of range; 2 on a usage error.

use std::process;
use wasm_spec::{Outcome, Val};

struct Call {
    export: String,
    args: Vec<Val>,
    writes: Vec<(u32, Vec<u8>)>,
    dumps: Vec<(u32, u32)>,
}

fn usage(why: &str) -> ! {
    eprintln!("wasm_run: {}", why);
    eprintln!("usage: wasm_run FILE EXPORT [ARG...] [--write AT HEX] [--dump AT LEN] [--fuel N] [--then EXPORT [ARG...] ...]");
    process::exit(2);
}

fn parse_u64(s: &str) -> u64 {
    let b = s.as_bytes();
    if b.is_empty() {
        usage("empty number");
    }
    let mut v: u64 = 0;
    for c in b.iter() {
        if *c < b'0' || *c > b'9' {
            usage("not a decimal number");
        }
        v = match v.checked_mul(10) {
            Some(x) => x,
            None => usage("number too large"),
        };
        v = match v.checked_add((*c - b'0') as u64) {
            Some(x) => x,
            None => usage("number too large"),
        };
    }
    v
}

// A signed or unsigned decimal, as its unsigned representative modulo 2^bits.
fn parse_int(s: &str, bits: u32) -> u64 {
    let (neg, digits) = match s.strip_prefix("-") {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    let mag = parse_u64(digits);
    let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    if neg {
        if mag > (1u64 << (bits - 1)) {
            usage("negative number out of range");
        }
        mag.wrapping_neg() & mask
    } else {
        if mag > mask {
            usage("number out of range");
        }
        mag
    }
}

fn parse_arg(s: &str) -> Val {
    if let Some(n) = s.strip_prefix("i32:") {
        return Val::I32(parse_int(n, 32) as u32);
    }
    if let Some(n) = s.strip_prefix("i64:") {
        return Val::I64(parse_int(n, 64));
    }
    usage("an argument is i32:N or i64:N")
}

fn hex_digit(c: u8) -> u8 {
    if c >= b'0' && c <= b'9' {
        c - b'0'
    } else if c >= b'a' && c <= b'f' {
        c - b'a' + 10
    } else if c >= b'A' && c <= b'F' {
        c - b'A' + 10
    } else {
        usage("bad hex digit")
    }
}

fn parse_hex(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    if b.len() % 2 != 0 {
        usage("hex of odd length");
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        out.push(hex_digit(b[i]) * 16 + hex_digit(b[i + 1]));
        i += 2;
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    let digits = b"0123456789abcdef";
    let mut out = String::new();
    for b in bytes.iter() {
        out.push(digits[(*b / 16) as usize] as char);
        out.push(digits[(*b % 16) as usize] as char);
    }
    out
}

fn show(v: &Val) -> String {
    match v {
        Val::I32(n) => format!("i32:{}", n),
        Val::I64(n) => format!("i64:{}", n),
    }
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    if argv.len() < 3 {
        usage("need FILE and EXPORT");
    }
    let mut fuel_each: u64 = 1_000_000_000;
    let mut calls: Vec<Call> = Vec::new();
    calls.push(Call { export: argv[2].clone(), args: Vec::new(), writes: Vec::new(), dumps: Vec::new() });
    let mut i = 3;
    while i < argv.len() {
        let a = argv[i].as_str();
        let last = calls.len() - 1;
        if a == "--write" {
            if i + 2 >= argv.len() {
                usage("--write AT HEX");
            }
            let at = parse_int(argv[i + 1].as_str(), 32) as u32;
            calls[last].writes.push((at, parse_hex(argv[i + 2].as_str())));
            i += 3;
        } else if a == "--dump" {
            if i + 2 >= argv.len() {
                usage("--dump AT LEN");
            }
            let at = parse_int(argv[i + 1].as_str(), 32) as u32;
            let len = parse_int(argv[i + 2].as_str(), 32) as u32;
            calls[last].dumps.push((at, len));
            i += 3;
        } else if a == "--fuel" {
            if i + 1 >= argv.len() {
                usage("--fuel N");
            }
            fuel_each = parse_u64(argv[i + 1].as_str());
            i += 2;
        } else if a == "--then" {
            if i + 1 >= argv.len() {
                usage("--then EXPORT");
            }
            calls.push(Call { export: argv[i + 1].clone(), args: Vec::new(), writes: Vec::new(), dumps: Vec::new() });
            i += 2;
        } else {
            calls[last].args.push(parse_arg(a));
            i += 1;
        }
    }
    let bytes = match std::fs::read(argv[1].as_str()) {
        Ok(b) => b,
        Err(_) => usage("cannot read FILE"),
    };
    let module = match wasm_spec::decode(&bytes) {
        Ok(m) => m,
        Err(e) => {
            println!("decode: {:?}", e);
            process::exit(1);
        }
    };
    let mut inst = match wasm_spec::instantiate(module) {
        Ok(x) => x,
        Err(e) => {
            println!("instantiate: {:?}", e);
            process::exit(1);
        }
    };
    for call in calls.iter() {
        for (at, b) in call.writes.iter() {
            if !inst.write(*at, b) {
                println!("write {} out of range", at);
                process::exit(1);
            }
        }
        let before = inst.executed();
        let mut fuel = fuel_each;
        let outcome = inst.invoke(call.export.as_str(), &call.args, &mut fuel);
        let what = match &outcome {
            Outcome::Returned(vs) => {
                let mut s = String::from("returned");
                for v in vs.iter() {
                    s.push(' ');
                    s.push_str(show(v).as_str());
                }
                s
            }
            Outcome::Trapped(t) => format!("trapped {:?}", t),
            Outcome::OutOfFuel => String::from("out-of-fuel"),
            Outcome::NoSuchExport => String::from("no-such-export"),
            Outcome::BadArguments => String::from("bad-arguments"),
        };
        println!("call {}: {}", call.export, what);
        for (at, len) in call.dumps.iter() {
            let mem = inst.memory();
            let lo = *at as usize;
            let hi = lo + *len as usize;
            if hi > mem.len() {
                println!("dump {} {}: out-of-range", at, len);
            } else {
                println!("dump {} {}: {}", at, len, hex(&mem[lo..hi]));
            }
        }
        println!("executed: {}", inst.executed() - before);
        if fuel + (inst.executed() - before) != fuel_each {
            eprintln!("wasm_run: fuel accounting differs from the executed count");
            process::exit(3);
        }
    }
}
