// Must NOT compile: `CorsPolicy` fields are private, so callers cannot forge a
// policy with `allow_any_origin: true` and `allow_credentials: true`.
// expect: has no visible field `allowed_origins`
// errors: 1
use cascabel_api::CorsPolicy;

fn main() {
    let _forged = CorsPolicy {
        allowed_origins: Vec::new(),
        allow_any_origin: true,
        allowed_methods: Vec::new(),
        allowed_headers: Vec::new(),
        exposed_headers: Vec::new(),
        allow_credentials: true,
        max_age_secs: 0,
    };
}
