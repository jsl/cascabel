// Must NOT compile: `LayoutCursor`'s fields are private, so external code cannot forge
// an out-of-range cursor bypassing its ghost invariant.
// expect: has no visible field `count`
// errors: 1
// deps: core std shed_zip32
use shed_zip32::limits::LayoutCursor;

fn main() {
    let _c = LayoutCursor { count: 0, local_end: 0, central_len: 0 };
}
