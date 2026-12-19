// Must NOT compile: allowing HTML (or SVG) uploads. The kinds are a closed enum of formats
// that are safe to serve with nosniff; there is no `Kind::Html` to declare.
// expect: has no member `Html`
// errors: 1
// deps: core std cascabel_files
use cascabel_files::{Kind, UploadDecl};

fn decl() -> UploadDecl {
    UploadDecl::public(b"page", &[Kind::Html], 1024)
}

fn main() {}
