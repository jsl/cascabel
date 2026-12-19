// Must NOT compile: `ByteRange` has private fields and ghost invariant `start <= end < total_len`;
// callers cannot forge an out-of-bounds byte range.
// expect: `ByteRange` has no visible field `start`
// errors: 1
use cascabel_assets::ByteRange;

fn main() {
    let _forged = ByteRange { start: 10, end: 99, total_len: 5 };
}
