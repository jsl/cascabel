// wasm_check FILE: decodes (exactly the subset of WASM-DESIGN.md §3) and validates (§3.4) a
// module with the reference interpreter of crate `wasm_spec`; prints `valid` and exits 0, or
// prints the error and exits 1. Also instantiates, so a data segment that does not fit
// (spec §4.5.4) is reported as `instantiate: DataOutOfRange`. Usage errors exit 2.

use std::process;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 2 {
        eprintln!("usage: wasm_check FILE");
        process::exit(2);
    }
    let bytes = match std::fs::read(args[1].as_str()) {
        Ok(b) => b,
        Err(_) => {
            eprintln!("wasm_check: cannot read {}", args[1]);
            process::exit(2);
        }
    };
    let module = match wasm_spec::decode(&bytes) {
        Ok(m) => m,
        Err(e) => {
            println!("decode: {:?}", e);
            process::exit(1);
        }
    };
    if let Err(e) = wasm_spec::validate(&module) {
        println!("validate: {:?}", e);
        process::exit(1);
    }
    match wasm_spec::instantiate(module) {
        Ok(_) => println!("valid"),
        Err(e) => {
            println!("instantiate: {:?}", e);
            process::exit(1);
        }
    }
}
