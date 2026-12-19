// Must NOT compile: reading stored bytes by digest, without a `Blob`. `BlobStore::read`
// takes a `&Blob`, which only `Files::open`/`open_public`/`save` make, after the tenant
// check; a digest from a URL or another tenant's row cannot be turned into bytes.
// expect: expected `&Blob`
// errors: 1
// deps: core std cascabel_files cascabel_files_store
use cascabel_files::Digest;
use cascabel_files_store::{BlobStore, MemStore};

fn sneak(store: &MemStore, d: &Digest) -> Vec<u8> {
    match store.read(d) {
        Ok(b) => b,
        Err(_) => Vec::new(),
    }
}

fn main() {}
