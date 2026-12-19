// Must NOT compile: `Level`'s field is private, so no code outside {{crate}} can make a
// `Level` above MAX_LEVEL; the only way in is `Level::new`, which checks.
// expect: has no visible field `value`
// errors: 1
// deps: core std {{crate}}
use {{crate}}::Level;

fn main() {
    let forged = Level { value: 500 };
    let _ = forged.get();
}
