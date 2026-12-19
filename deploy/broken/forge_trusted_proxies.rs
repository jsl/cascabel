// Must NOT compile: `TrustedProxies` cannot be forged directly or built from raw
// untrusted strings; callers must construct typed `Cidr` blocks.
// expect: `TrustedProxies` has no visible field `blocks`
// errors: 1
use cascabel_deploy::TrustedProxies;

fn main() {
    let _forged = TrustedProxies { blocks: Vec::new() };
}
