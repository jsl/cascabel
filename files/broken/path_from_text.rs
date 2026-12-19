// Must NOT compile: building a storage path from a client's text. `blob_path` takes a
// `Digest`, never bytes, so a filename or id cannot reach the file system.
// expect: expected `&Digest`
// errors: 1
// deps: core std cascabel_files
use cascabel_files::{blob_path, Root};

fn sneak(root: &Root, client_name: &[u8]) -> Vec<u8> {
    blob_path(root, client_name)
}

fn main() {}
