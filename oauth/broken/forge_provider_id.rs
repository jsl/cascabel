// Must NOT compile: a `ProviderId` comes only from `OAuthDecl::add`, which checked the provider
// against the app's outbound declaration; an app cannot point a flow at a provider it never
// declared.
// expect: `ProviderId` has no visible field `index`
// errors: 1
// deps: core std cascabel_oauth
use cascabel_oauth::ProviderId;

fn main() {
    let id = ProviderId { index: 7 };
    let _ = id.index();
}
