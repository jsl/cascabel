// Must NOT compile: `ParsedEntry`'s fields are private, so external code cannot forge
// a parsed entry with mismatched CRC-32 or invalid relative name.
// expect: has no visible field `name`
// errors: 1
// deps: core std shed_zip32
use shed_zip32::reader::ParsedEntry;

fn main() {
    let _e = ParsedEntry {
        name: Vec::new(),
        data: Vec::new(),
        crc32: 0,
        local_offset: 0,
        version_needed: 20,
        dos_time: 0,
        dos_date: 33,
    };
}
