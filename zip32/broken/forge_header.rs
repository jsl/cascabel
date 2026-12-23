// Must NOT compile: `LocalHeader`'s fields are private, so external code cannot forge
// a header with invalid `version_needed`, `size`, or `name_len`.
// expect: has no visible field `version_needed`
// errors: 1
// deps: core std shed_zip32
use shed_zip32::codec::LocalHeader;

fn main() {
    let _h = LocalHeader {
        version_needed: 45,
        dos_time: 0,
        dos_date: 33,
        crc32: 0,
        size: 0,
        name_len: 0,
    };
}
