// expect: `GateKey` has no visible field `gate`
// deps: core std cascabel cascabel_accounts
//! `GateKey` is made only by `SecureBuilder::second_factor_gate`: it has no visible field
//! and no public constructor.
use cascabel::GateKey;

fn main() {
    let _key = GateKey { gate: 1 };
}
