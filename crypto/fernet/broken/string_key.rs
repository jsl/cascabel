// Must NOT compile: keys are typed; a rotation is built from `FernetKey`s, never from the
// text of a setting.
// expect: expected `FernetKey`, found `&str`
// errors: 1
// deps: core std cascabel_fernet
use cascabel_fernet::FernetKeys;

fn main() {
    let _keys = FernetKeys::new("cw_0x689RpI-jtRR7oE8h_eQsKImvJapLeSbXpwF4e4=");
}
