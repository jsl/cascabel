// Must NOT compile: a declaration's purpose fixes the type it loads. A cookie-encryption key
// cannot be loaded as a signing key.
// expect: expected `HmacKey`, found `XKey`
// errors: 1
use cascabel_crypto::{HmacKey, KeyDecl};

fn main() {
    let cookies = KeyDecl::encrypt_cookies("session cookie", "COOKIE_KEY");
    let signer: HmacKey = cookies.load(b"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").ok().unwrap();
    println!("{}", signer.sign(b"x").to_hex().len());
}
