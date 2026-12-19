// wasm_spec_self_check: the reference interpreter on hand-assembled modules, with expected
// results written out, no Node needed. The seed module's numbers (342 instructions, 15 at 16,
// 0xFFFFFFE3 at 0 after the trap) are the same that proofs/Examples.antt checks by `refl`
// against the AnTT interpreter, so this is also a twin check of src/lib.rs against
// specs/Exec.antt on that module. Exits 0 and prints "self-check: N checks passed", or panics.

use wasm_spec::{decode, instantiate, validate, DecodeError, InstantiateError, Outcome, Trap, Val, ValidateError};

// WASM-DESIGN.md §0.2's 162-byte module (the same bytes as test/modules.js's seed.wasm).
const SEED: [u8; 162] = [
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f,
    0x03, 0x03, 0x02, 0x00, 0x00, 0x05, 0x04, 0x01, 0x01, 0x02, 0x02, 0x06, 0x07, 0x01, 0x7f, 0x01,
    0x41, 0x80, 0x20, 0x0b, 0x07, 0x18, 0x03, 0x06, 0x6d, 0x65, 0x6d, 0x6f, 0x72, 0x79, 0x02, 0x00,
    0x04, 0x73, 0x74, 0x65, 0x70, 0x00, 0x00, 0x04, 0x62, 0x6f, 0x6f, 0x6d, 0x00, 0x01, 0x0a, 0x56,
    0x02, 0x49, 0x01, 0x01, 0x7e, 0x41, 0x10, 0x41, 0x08, 0x29, 0x00, 0x00, 0x20, 0x00, 0x29, 0x00,
    0x00, 0x7e, 0x22, 0x01, 0x42, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x20, 0x01, 0x42,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x57, 0x1b, 0x37, 0x00, 0x00, 0x02, 0x40, 0x03,
    0x40, 0x20, 0x00, 0x45, 0x0d, 0x01, 0x20, 0x00, 0x41, 0x01, 0x6b, 0x21, 0x00, 0x0c, 0x00, 0x0b,
    0x0b, 0x41, 0x00, 0x23, 0x00, 0x36, 0x00, 0x00, 0x41, 0x07, 0x0b, 0x0a, 0x00, 0x41, 0x00, 0x41,
    0x63, 0x36, 0x00, 0x00, 0x00, 0x0b, 0x0b, 0x0a, 0x01, 0x00, 0x41, 0x20, 0x0b, 0x04, 0x43, 0x53,
    0x42, 0x31,
];

const MAGIC: [u8; 8] = [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];

fn with_magic(rest: &[u8]) -> Vec<u8> {
    let mut v = MAGIC.to_vec();
    v.extend_from_slice(rest);
    v
}

struct Checks {
    n: u32,
}

impl Checks {
    fn ok(&mut self, cond: bool, what: &str) {
        if !cond {
            panic!("self-check FAILED: {}", what);
        }
        self.n += 1;
    }
}

fn main() {
    let mut c = Checks { n: 0 };

    // decode and validate
    let m = match decode(&SEED) {
        Ok(m) => m,
        Err(e) => panic!("seed does not decode: {:?}", e),
    };
    c.ok(validate(&m).is_ok(), "seed validates");
    c.ok(m.pages() == 2, "seed has 2 pages");
    let ex = m.exports();
    c.ok(ex.len() == 3, "seed has 3 exports");
    c.ok(ex[0].0 == "memory" && !ex[0].1, "export 0 is the memory");
    c.ok(ex[1].0 == "step" && ex[1].1, "export 1 is step");
    c.ok(ex[2].0 == "boom" && ex[2].1, "export 2 is boom");

    // instantiate: the data segment "CSB1" at 32
    let mut inst = match instantiate(m) {
        Ok(i) => i,
        Err(e) => panic!("seed does not instantiate: {:?}", e),
    };
    c.ok(inst.memory().len() == 131072, "memory is 2 pages");
    c.ok(&inst.memory()[32..36] == b"CSB1", "data segment at 32");

    // step(40) after the host writes 3 at 8 and 5 at 40: returns 7 in 342 instructions
    c.ok(inst.write(8, &[3, 0, 0, 0, 0, 0, 0, 0]), "write at 8");
    c.ok(inst.write(40, &[5, 0, 0, 0, 0, 0, 0, 0]), "write at 40");
    let mut fuel = 1000u64;
    let o = inst.invoke("step", &[Val::I32(40)], &mut fuel);
    c.ok(o == Outcome::Returned(vec![Val::I32(7)]), "step(40) returns 7");
    c.ok(fuel == 1000 - 342, "step(40) spends 342 units of fuel (as Examples.antt seed-fuel-enough)");
    c.ok(inst.executed() == 342, "executed counts 342");
    c.ok(inst.memory()[16..24] == [15, 0, 0, 0, 0, 0, 0, 0], "3 * 5 stored at 16");
    c.ok(inst.memory()[0..4] == [0, 16, 0, 0], "global 4096 stored at 0");

    // with 341 units it runs out (as Examples.antt seed-fuel-short)
    let mut fuel = 341u64;
    let o = inst.invoke("step", &[Val::I32(40)], &mut fuel);
    c.ok(o == Outcome::OutOfFuel, "step(40) with 341 runs out");
    c.ok(fuel == 0 && inst.executed() == 342 + 341, "out of fuel: all of it spent");

    // boom(0) stores, then traps: the store persists (Examples.antt seed-boom-store-persists)
    let mut fuel = 100u64;
    let o = inst.invoke("boom", &[Val::I32(0)], &mut fuel);
    c.ok(o == Outcome::Trapped(Trap::Unreachable), "boom traps on unreachable");
    c.ok(inst.memory()[0..4] == [0xe3, 0xff, 0xff, 0xff], "the store before the trap persists");
    let mut fuel = 1000u64;
    let o = inst.invoke("step", &[Val::I32(40)], &mut fuel);
    c.ok(o == Outcome::Returned(vec![Val::I32(7)]), "the instance is usable after a trap");

    // calls that never start
    let mut fuel = 10u64;
    c.ok(inst.invoke("memory", &[], &mut fuel) == Outcome::NoSuchExport, "the memory export is not a function");
    c.ok(inst.invoke("nope", &[], &mut fuel) == Outcome::NoSuchExport, "a missing export");
    c.ok(inst.invoke("step", &[Val::I64(40)], &mut fuel) == Outcome::BadArguments, "an i64 for an i32 parameter");
    c.ok(inst.invoke("step", &[], &mut fuel) == Outcome::BadArguments, "too few arguments");
    c.ok(fuel == 10, "a call that never starts spends nothing");

    // host writes: false and no change when out of range
    let before = inst.memory()[131071];
    c.ok(!inst.write(131071, &[1, 2]), "a write past the end is refused");
    c.ok(inst.memory()[131071] == before, "and changes nothing");
    c.ok(inst.write(131070, &[1, 2]), "a write up to the end is allowed");

    // decode errors
    c.ok(decode(&[0, 0x61, 0x73]) == Err(DecodeError::BadHeader), "short header");
    c.ok(decode(&MAGIC) == Err(DecodeError::BadSection(5)), "no memory section");
    c.ok(decode(&with_magic(&[2, 1, 0])) == Err(DecodeError::Unsupported(2)), "an import section");
    c.ok(decode(&with_magic(&[5, 4, 1, 1, 1, 2])) == Err(DecodeError::BadSection(5)), "min != max");
    c.ok(decode(&with_magic(&[5, 4, 1, 1, 1, 1, 1, 1, 0])) == Err(DecodeError::SectionOrder(1)), "type section after memory");
    c.ok(decode(&with_magic(&[5, 9, 1, 1, 1, 1])) == Err(DecodeError::Truncated), "a section longer than the file");

    // validation: i64.const where the function returns i32
    let bad = with_magic(&[1, 5, 1, 0x60, 0, 1, 0x7f, 3, 2, 1, 0, 5, 4, 1, 1, 1, 1, 10, 6, 1, 4, 0, 0x42, 1, 0x0b]);
    match decode(&bad) {
        Ok(m) => c.ok(validate(&m) == Err(ValidateError::TypeMismatch { func: 0 }), "type mismatch in function 0"),
        Err(e) => panic!("the ill-typed module should decode: {:?}", e),
    }

    // instantiation: a data segment that does not fit
    let late = with_magic(&[5, 4, 1, 1, 1, 1, 11, 10, 1, 0, 0x41, 0xff, 0xff, 0x03, 0x0b, 2, 1, 2]);
    match decode(&late) {
        Ok(m) => c.ok(matches!(instantiate(m), Err(InstantiateError::DataOutOfRange)), "data segment past the end"),
        Err(e) => panic!("the late-data module should decode: {:?}", e),
    }

    println!("self-check: {} checks passed", c.n);
}
