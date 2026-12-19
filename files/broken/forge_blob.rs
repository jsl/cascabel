// Must NOT compile: a `Blob` made by hand to read another tenant's file. Its fields are
// private; only `Files` makes one from a reference row the evidence allowed.
// expect: `Blob` has no visible field
// errors: 1
// deps: core std cascabel_files cascabel_files_store
use cascabel_files::{Digest, Kind, Visibility};
use cascabel_files_store::Blob;

fn sneak(d: Digest) -> Blob {
    Blob { id: 1, account: 2, digest: d, kind: Kind::Pdf, size: 1, name: b"x".to_vec(), field: String::new(), visibility: Visibility::TenantPrivate }
}

fn main() {}
