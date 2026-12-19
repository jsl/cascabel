// A minimal app and its tests through the kit (USAGE.md shows this file; the check builds it).
use cascabel::view::text;
use cascabel::{root, Access, Allowed, Cx, Error, Field, Guard, Html, PolicyDecl, Response, Router, SessionConfig, Tag, Who};
use cascabel_authz::Hmac;
use cascabel_testkit_shell::{Matrix, Principal, Probe, Report, Sel, SignIn, TestClient};

const USER: Field = Field::new("user", "User");
const PASSWORD: Field = Field::new("password", "Password");

// The app's own sign-in (a demo: one user, no password hash).
fn login(cx: &Cx, _: &()) -> Result<Response, Error> {
    let form = cx.form()?;
    if form.get(USER) == Some("ann") && form.get(PASSWORD) == Some("pw") {
        return Ok(Response::see_other(&root().href()).with_session(cx.start_session(1, 1, "member")?));
    }
    Ok(Response::see_other(&root().lit("login").href()))
}

fn home(_: &Cx, _: &(), _: &Allowed) -> Result<Html, Error> {
    Ok(cascabel::view::el(Tag::P, cascabel::Attrs::new(), vec![text("hello")]))
}

fn main() {
    let policy = PolicyDecl::new().roles(&["member"]).resource("page", &["view"]).allow("page", "view", Who::Member);
    let sessions = SessionConfig::new(Hmac::new(b"usage example key, thirty-two by"), 600).login_page(root().lit("login").href());
    let builder = Router::secure(Access::new(policy, sessions).unwrap())
        .public_post_read(root().lit("login"), login)
        .page_for(root(), Guard::new("page", "view"), home);
    let rows = builder.table().to_vec(); // the registrations, for the policy matrix
    let kit = TestClient::new(builder.build().unwrap(), ());
    let how = SignIn { path: root().lit("login").href(), user: USER, password: PASSWORD, secret: "pw".to_string() };
    let ann = kit.sign_in(&how, "ann").unwrap();

    let mut report = Report::new("minimal");
    report.case("ann sees hello", || {
        let doc = kit.as_(&ann).get(&root().href()).expect_status(200)?.html()?;
        doc.expect_text(doc.one(&Sel::tag(Tag::P))?, "hello")
    });
    report.case("anonymous goes to sign in", || {
        kit.anonymous().get(&root().href()).expect_redirect(&root().lit("login").href()).map(|_| ())
    });
    let access = kit.router().access().unwrap().clone();
    Matrix::new(&access, &rows)
        .principal(Principal { user: "ann", role: "member", account: 1, principal: 1 })
        .probe("GET /", Probe::Page { href: root().href() })
        .run(&kit, &how, &mut report);
    println!("{}", String::from_utf8_lossy(&report.to_json()));
    std::process::exit(report.exit_code());
}
