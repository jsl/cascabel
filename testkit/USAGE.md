# Test kit: for agents testing the app they wrote

`cascabel_testkit` (pure, proved) and `cascabel_testkit_shell` (in-process client, Rust dialect,
tested). No browser, no socket, no unseeded randomness, no wall clock.

## What you declare

| Declaration | Gives you |
|---|---|
| `TestClient::new(router, state)` | Requests through the real `Router::handle`: `get`, `fragment`, `post_form`, `call(sig, &Args)` |
| `SignIn { path, user, password, secret }` | Real sessions from the app's own sign-in route: `kit.sign_in(&how, "ann")` then `kit.as_(&ann)` |
| `Factory::new(entity_def)` | `row(seed)`, `rows`, `boundaries(&row)`, `invalids(&row)`, `args(&values, sig)` |
| `Matrix::new(&access, &rows)` + `.principal(..)`, `.objects(..)`, `.probe(key, Probe::..)` | Every guarded registration × principal × own/same-account/other-account/no session, against the proved decision |
| `Widget::new(&checked, values)` | `click`/`send(msg, Arg)`, `expect_field`, `calls`, `effects`, `view()` |
| `for_all_ints(seed, cases, lo, hi, prop)` | A seeded property check that shrinks a counterexample by halving |
| `Report` / `Plan` + `describe` | Results and the test plan as Markdown and JSON |

## A complete example (`examples/minimal.rs`, built and run by `check-with-rattle.sh`)

```rust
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
```

Assertions return `Result<_, Failure>`; a case is a closure using `?`. `TestResponse` has
`expect_status`, `expect_redirect`, `expect_header`, `html()` (a `Doc`: `find`, `one`,
`expect_count`, `text`, `attr`, `has_flag` with typed `Sel::tag(Tag::Li).attr(AttrName::Class, "card")`),
`json()`, `proc_ok(sig)` (a `Record` checked against the result shape), `expect_refused("forbidden")`
and `issues()` (the 422 `(field, code)` pairs). The board's full suite is `examples/board_kit.rs`.

## What the compiler refuses (`broken/`, each one error)

| You write | Error |
|---|---|
| `Session { user, cookie }` (a made-up session) | `` `Session` has no visible field `cookie` `` |
| `kit.as_(&cookie_string)` | ``expected `&Session`, found `&String` `` |
| `Rng { state: clock }` (unseeded randomness) | `` `Rng` has no visible field `state` `` |
| `Shrink { lo: 9, hi: 1 }` | `` `Shrink` has no visible field `lo` `` |

## Error codes (`KitError::code()`, stable)

`status header not_html element content not_json json procedure args_shape sign_in no_row
policy unprobed policy_table message widget property`. A skip (`unprobed`) is never a pass.

## Proved, tested, trusted

| Claim | Kind |
|---|---|
| Every row from `row`/`boundaries` satisfies the entity's bounds and checks; every `invalids` row does not (db_schema's own `conforms` spec) | proved |
| Int, Bool, Text, Blob, Ref values are in bounds by construction; draws stay in `lo..=hi`; `bias`/`unbias` agree with db_schema's model | proved |
| Every `Shrink` step narrows its interval (shrinking ends) | proved |
| `expect`: no session → unauthenticated; other account → hidden; else the decision | proved |
| Enum/Real values in bounds by construction; `row` finds a row when one exists | tested (filter proved) |
| Client, HTML tree, matrix runner, widget driver, reports | tested (`testkit_check`, `board_kit`) |
| The in-process path equals the socket path (`Router::handle` after parsing) | trusted; keep the live scripts |

Details: `PROOF-STATUS.md`, `status.json`.

## Do not

- Do not hand-write fixtures: take `factory.row(seed)` and change one field with `with`.
- Do not mint cookies or reuse a browser's: sign in through the app's route.
- Do not test a guarded registration only by hand: give the matrix a probe; an unprobed one is reported.
- Do not read the clock or `/dev/urandom` in a test: use a seed and `Widget::at(ms)`.
- Do not parse HTML with string search: use `Doc` and `Sel`.
