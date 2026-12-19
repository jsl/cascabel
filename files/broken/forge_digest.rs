// Must NOT compile: a `Digest` made from caller bytes. Its fields are private and its ghost
// invariant says 32 bytes, so the only ways in are `Digest::of` (hash the content) and
// `Digest::from_hex` (64 lowercase hex digits). A forged digest could name any path.
// expect: `Digest` has no visible field `bytes`
// errors: 1
// deps: core std cascabel_files
use cascabel_files::{blob_path, Digest, Root};

fn sneak(root: &Root) -> Vec<u8> {
    let d = Digest { bytes: b"../../etc/passwd".to_vec() };
    blob_path(root, &d)
}

fn main() {}
