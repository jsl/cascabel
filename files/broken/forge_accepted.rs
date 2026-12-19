// Must NOT compile: an `Accepted` upload that skipped sniffing. Its fields are private;
// only `accept`/`receive` make one, after the magic bytes matched an allowed kind.
// expect: `Accepted` has no visible field
// errors: 1
// deps: core std cascabel_files
use cascabel_files::{Accepted, Kind, KindSet, Visibility};

fn sneak(html: Vec<u8>) -> Accepted {
    Accepted {
        field: b"avatar",
        filename: b"x.png".to_vec(),
        kind: Kind::Png,
        visibility: Visibility::Public,
        content: html,
        max_bytes: 1024,
        kinds: KindSet::images(),
    }
}

fn main() {}
