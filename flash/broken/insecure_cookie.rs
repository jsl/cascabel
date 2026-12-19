// Must NOT compile: a `SetCookie`'s bytes are private; only the crate makes one, always with
// `__Host-flash`, `Path=/; Secure; HttpOnly; SameSite=Lax`. A caller cannot drop `Secure`.
// expect: `SetCookie` has no visible field `bytes`
// errors: 1
// deps: core std cascabel_core cascabel_crypto cascabel_flash
use cascabel_flash::SetCookie;

fn main() {
    let weak = SetCookie { bytes: b"flash=00; Path=/".to_vec() };
    let _ = weak.as_bytes();
}
