// Must NOT compile: `Delimiter`'s field is private, so no code outside cascabel_csv can make a
// delimiter of `"` (which would let a field end early); the only ways in are the checked
// `Delimiter::new` and the fixed constructors.
// expect: has no visible field `byte`
// errors: 1
// deps: core std cascabel_csv
use cascabel_csv::{encode, Delimiter};

fn main() {
    let forged = Delimiter { byte: 34 };
    let _ = encode(forged, &[]);
}
