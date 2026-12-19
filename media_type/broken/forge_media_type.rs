// Must NOT compile: `MediaType`'s fields are private, so nothing outside can forge a wildcard or bad token.
// expect: `MediaType` has no visible field `type_name`
// errors: 1
// deps: core std shed_media_type
use shed_media_type::MediaType;

fn main() {
    let _m = MediaType {
        type_name: b"*".to_vec(),
        subtype: b"*".to_vec(),
    };
}
