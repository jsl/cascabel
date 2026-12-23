// Must NOT compile: `ZipWriter::local_buf` is private, so external code cannot corrupt
// the writer's encoded local buffer or break its ghost invariant.
// expect: has no visible field `local_buf`
// errors: 1
// deps: core std shed_zip32
use shed_zip32::writer::ZipWriter;

fn main() {
    let w = ZipWriter::new();
    let _len = w.local_buf.len();
}
