// Must NOT compile: `ApiPrincipal` fields are private, so callers cannot forge an
// authenticated principal without passing `verify_token`.
// expect: has no visible field `tenant_id`
// errors: 1
use cascabel_api::ApiPrincipal;

fn main() {
    let _forged = ApiPrincipal {
        tenant_id: 1,
        token_id: 1,
        granted_scopes: 0xff,
        required_scopes: 0xff,
    };
}
