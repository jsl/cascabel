// Must NOT compile: the AES block cipher is crate-private; apps reach it only through
// `FernetKey`, which authenticates before it decrypts.
// expect: nothing named `aes` is in scope
// errors: 1
// deps: core std cascabel_fernet
use cascabel_fernet::aes;

fn main() {
    let ks = aes::expand(&[0u8; 16]);
    let _ = aes::decrypt_block(&ks, [0u8; 16]);
}
