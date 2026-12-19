//! testkit_check: counted checks of the test kit, both halves, on a small notes app of its
//! own (no socket). Planted bugs in that app (an object locator that ignores the account,
//! one that forgets the owner) must be caught by the policy matrix.
//!
//!   testkit_check [--json PATH]     prints one line per failure and the counts; exit 1 on any

use std::collections::BTreeSet;

use cascabel::client_expr::{Arg, Builder, ErrArg, Name, Value as W, MAX_INT};
use cascabel::view::{el, text};
use cascabel::{
    codec, root, Access, Allowed, Attrs, Cx, Error, Field, Guard, Html, Located, Outbox, PolicyDecl, ProcError, Procedure, Response, Router,
    SessionConfig, Tag, WriteProc, Who,
};
use cascabel_authz::Hmac;
use cascabel_testkit::{bias, boundary_row, expect, int_between, invalid_row, unbias, valid_row, Breach, Edge, Expect, Rng, Shrink, BREACHES, EDGES};
use cascabel_testkit_shell::html::{Doc, Sel};
use cascabel_testkit_shell::matrix::{Matrix, Principal, Probe};
use cascabel_testkit_shell::prop::{for_all_ints, shrink_len, PropOutcome};
use cascabel_testkit_shell::report::{describe, CaseOutcome, Plan, Report};
use cascabel_testkit_shell::{Args, Factory, Failure, KitError, SignIn, TestClient, Widget};
use db_schema::{conforms, field_conforms, Check, CmpOp, EntityDef, FieldDef, FieldType, NamedCheck, Operand, Value};

// ---------------------------------------------------------------- an entity with every type

fn field(name: &str, ty: FieldType, nullable: bool) -> FieldDef {
    FieldDef { name: name.to_string(), ty, nullable, default: None }
}

fn task_def() -> EntityDef {
    EntityDef {
        name: "task".to_string(),
        fields: vec![
            field("title", FieldType::Text { min_len: 1, max_len: 80 }, false),
            field("hours", FieldType::Int { min: -5, max: 40 }, false),
            field("done", FieldType::Bool, false),
            field("state", FieldType::Enum { names: vec!["open".to_string(), "closed".to_string()] }, false),
            field("start", FieldType::Int { min: 0, max: 100 }, true),
            field("end", FieldType::Int { min: 0, max: 100 }, true),
            field("note", FieldType::Text { min_len: 0, max_len: 500 }, true),
            field("blob", FieldType::Blob { max_len: 16 }, false),
            field("parent", FieldType::Ref { entity: "task".to_string(), on_delete: db_schema::OnDelete::Restrict }, true),
            field("big", FieldType::Int { min: -9223372036854775807, max: 9223372036854775807 }, false),
        ],
        uniques: vec![],
        checks: vec![NamedCheck { name: "end_after_start".to_string(), check: Check::Cmp { left: Operand::Field(5), op: CmpOp::Ge, right: Operand::Field(4) } }],
    }
}

// ---------------------------------------------------------------- a small secure app

struct Note {
    id: i64,
    account: u64,
    owner: u64,
}

struct Notes {
    notes: Vec<Note>,
    next: i64,
}

const LOGIN_USER: Field = Field::new("user", "User");
const LOGIN_PASSWORD: Field = Field::new("password", "Password");
const PEOPLE: [Principal; 3] = [
    Principal { user: "ann", role: "admin", account: 1, principal: 1 },
    Principal { user: "ben", role: "member", account: 1, principal: 2 },
    Principal { user: "cat", role: "member", account: 2, principal: 3 },
];

fn policy() -> PolicyDecl {
    PolicyDecl::new()
        .roles(&["member", "admin"])
        .resource("note", &["view", "create", "delete"])
        .allow("note", "view", Who::Member)
        .allow("note", "create", Who::Member)
        .allow("note", "delete", Who::Owner)
        .allow("note", "delete", Who::Role("admin"))
}

fn login(cx: &Cx, _s: &Notes) -> Result<Response, Error> {
    let form = cx.form()?;
    let user = form.get(LOGIN_USER).unwrap_or("");
    let ok = form.get(LOGIN_PASSWORD) == Some("pw");
    match PEOPLE.iter().find(|p| p.user == user) {
        Some(p) if ok => Ok(Response::see_other(&root().href()).with_session(cx.start_session(p.principal, p.account, p.role)?)),
        _ => Ok(Response::see_other(&root().lit("login").href())),
    }
}

fn home(_cx: &Cx, s: &Notes, allowed: &Allowed) -> Result<Html, Error> {
    let mine = s.notes.iter().filter(|n| n.account == allowed.tenant().account()).count();
    Ok(el(Tag::Main, Attrs::new(), vec![el(Tag::P, Attrs::new(), vec![text(&format!("{} notes", mine))])]))
}

fn create_proc() -> WriteProc<String, i64> {
    Procedure::write("note_create", codec::text("title", 80), codec::int("id", 1, MAX_INT))
}

fn delete_proc() -> WriteProc<i64, ()> {
    Procedure::write("note_delete", codec::int("id", 1, MAX_INT), codec::unit())
}

fn note_create(_cx: &Cx, s: &mut Notes, _title: String, allowed: &Allowed, _out: &mut Outbox) -> Result<i64, ProcError> {
    let subject = allowed.subject();
    s.next += 1;
    s.notes.push(Note { id: s.next, account: subject.account(), owner: subject.principal() });
    Ok(s.next)
}

fn note_delete(_cx: &Cx, s: &mut Notes, _id: i64, allowed: &Allowed, _out: &mut Outbox) -> Result<(), ProcError> {
    let before = s.notes.len();
    s.notes.retain(|n| n.id as u64 != allowed.object());
    if s.notes.len() < before { Ok(()) } else { Err(ProcError::NotFound) }
}

fn locate(s: &Notes, id: i64) -> Option<Located> {
    s.notes.iter().find(|n| n.id == id).map(|n| Located { account: n.account, owner: n.owner })
}

/// Planted bug 1: the locator says every note is in account 1.
fn locate_any_account(s: &Notes, id: i64) -> Option<Located> {
    s.notes.iter().find(|n| n.id == id).map(|n| Located { account: 1, owner: n.owner })
}

/// Planted bug 2: the locator forgets the owner.
fn locate_no_owner(s: &Notes, id: i64) -> Option<Located> {
    s.notes.iter().find(|n| n.id == id).map(|n| Located { account: n.account, owner: 0 })
}

fn id_of(id: &i64) -> i64 {
    *id
}

/// Not the default (2 MiB), so the check below sees `SecureBuilder::body_limit` take effect.
const NOTES_BODY_LIMIT: usize = 3 * 1024 * 1024 + 7;

fn notes_app(locator: fn(&Notes, i64) -> Option<Located>) -> (TestClient<Notes>, Vec<cascabel::Registration>) {
    let access = match Access::new(policy(), SessionConfig::new(Hmac::new(b"testkit self-check key, 32 bytes"), 3600).login_page(root().lit("login").href())) {
        Ok(a) => a,
        Err(e) => panic!("policy: {:?}", e),
    };
    let builder = Router::secure(access)
        .body_limit(NOTES_BODY_LIMIT)
        .public_post_read(root().lit("login"), login)
        .page_for(root(), Guard::new("note", "view"), home)
        .procedure_mut_for(&create_proc(), Guard::new("note", "create"), note_create)
        .procedure_on(&delete_proc(), Guard::new("note", "delete").on(id_of, locator), note_delete);
    let rows = builder.table().to_vec();
    let router = match builder.build() {
        Ok(r) => r,
        Err(e) => panic!("router: {:?}", e),
    };
    (TestClient::new(router, Notes { notes: Vec::new(), next: 0 }), rows)
}

fn sign_in() -> SignIn {
    SignIn { path: root().lit("login").href(), user: LOGIN_USER, password: LOGIN_PASSWORD, secret: "pw".to_string() }
}

fn notes_matrix(client: &TestClient<Notes>, rows: &[cascabel::Registration]) -> Matrix<Notes> {
    let access = match client.router().access() {
        Some(a) => a.clone(),
        None => panic!("no access"),
    };
    let mut m = Matrix::new(&access, rows);
    for p in PEOPLE.iter() {
        m = m.principal(*p);
    }
    m.objects(Box::new(|c: &TestClient<Notes>, s, _seed| {
        let r = c.as_(s).call(create_proc().sig(), &Args::for_proc(create_proc().sig()).str("title", "x"))?;
        Ok(r.proc_ok(create_proc().sig())?.int(0))
    }))
    .probe("GET /", Probe::Page { href: root().href() })
    .probe("POST /_cascabel/rpc/note_create", Probe::Collection { sig: create_proc().sig().clone(), args: Box::new(|seed| Args::for_proc(create_proc().sig()).str("title", &format!("n{}", seed))) })
    .probe("POST /_cascabel/rpc/note_delete", Probe::Object { sig: delete_proc().sig().clone(), args: Box::new(|id, _| Args::for_proc(delete_proc().sig()).int("id", id)) })
}

fn n(text: &str) -> Name {
    match Name::new(text.as_bytes()) {
        Some(x) => x,
        None => panic!("name {}", text),
    }
}

fn counter() -> cascabel::client_expr::Checked {
    let mut b = Builder::new(n("counter"));
    let count = b.field_int(n("count"));
    let note = b.field_str(n("note"));
    let inc = b.msg(n("inc"));
    let failed = b.msg_err(n("failed"));
    let one = b.int(1);
    let cur = b.get_int(count);
    let next = b.add(cur, one);
    let s = b.set_int(count, next);
    b.on(inc.tag(), vec![s], vec![]);
    let msg = b.str(b"failed");
    let s = b.set_str(note, msg);
    b.on(failed.tag(), vec![s], vec![]);
    let click = b.on_click(inc);
    let cur = b.get_int(count);
    let shown = b.show(cur);
    let t = b.text(shown);
    let btn = b.el(Tag::Button, vec![click], vec![t]);
    let g = b.get_str(note);
    let t = b.text(g);
    let p = b.el(Tag::P, vec![], vec![t]);
    let top = b.el(Tag::Div, vec![], vec![btn, p]);
    match b.finish(top) {
        Ok(c) => c,
        Err(_) => panic!("counter does not check"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut r = Report::new("testkit_check");

    // ------------------------------------------------------------ the seeded source
    let a: Vec<u64> = { let mut g = Rng::new(42); (0..8).map(|_| g.next_u64()).collect() };
    let b: Vec<u64> = { let mut g = Rng::new(42); (0..8).map(|_| g.next_u64()).collect() };
    r.check("rng: the same seed gives the same sequence", a == b);
    r.check("rng: SplitMix64 reference value for seed 0", Rng::new(0).next_u64() == 16294208416658607535);
    let mut g = Rng::new(7);
    let mut in_bounds = true;
    for i in 0..20000u64 {
        let n = 1 + i % 97;
        in_bounds &= g.below(n) < n;
        let (lo, hi) = (i, i + i % 13);
        let x = g.between(lo, hi);
        in_bounds &= lo <= x && x <= hi;
        let (slo, shi) = (-(i as i64) * 1000, (i as i64) % 50);
        let y = int_between(&mut g, slo, shi);
        in_bounds &= slo <= y && y <= shi;
    }
    r.check("rng: 60,000 draws of below/between/int_between inside their bounds", in_bounds);
    let mut full = true;
    for v in [i64::MIN + 1, -1, 0, 1, i64::MAX, -9223372036854775807, 12345] {
        full &= unbias(bias(v)) == v;
    }
    r.check("bias/unbias: round trip at the extremes", full && bias(0) == 9223372036854775808 && bias(-1) < bias(0));

    // ------------------------------------------------------------ shrinking
    let mut s = Shrink::new(0, u64::MAX);
    let mut steps = 0;
    while let Some(c) = s.candidate() {
        s = s.record(c >= 1000);
        steps += 1;
    }
    r.check("shrink: the full u64 range ends in at most 65 steps, at the least failing value", steps <= 65 && s.best() == 1000 && s.done());
    let out = for_all_ints(9, 500, -1_000_000, 1_000_000, |x| x < 777);
    r.case("prop: x < 777 is falsified and shrunk to 777", || match out {
        PropOutcome::Falsified { shrunk: 777, steps, .. } if steps <= 64 => Ok(()),
        other => Err(Failure::new(KitError::Property, format!("{:?}", other))),
    });
    r.check("prop: a true property holds on every case", for_all_ints(3, 2000, i64::MIN + 1, i64::MAX, |x| x.checked_mul(1).is_some()) == PropOutcome::Held { cases: 2000 });
    r.check("prop: falsified shows the counterexample in its failure", matches!(for_all_ints(1, 50, 0, 100, |x| x < 0).into_result("x<0"), Err(f) if f.error == KitError::Property && f.detail.contains("shrunk")));
    r.check("prop: shrink_len finds the least failing length", shrink_len(0, 500, &|len| len < 81).0 == 81);

    // ------------------------------------------------------------ factories
    let def = task_def();
    let mut all_conform = true;
    let mut produced = 0;
    for seed in 0..2000u64 {
        if let Some(vs) = valid_row(&def, seed) {
            produced += 1;
            all_conform &= conforms(&def, &vs);
        }
    }
    r.check("factory: 2,000 seeds give 2,000 rows (checks across nullable fields included)", produced == 2000);
    r.check("factory: every generated row conforms (also proved: valid_row's `valid`)", all_conform);
    let mut per_field = true;
    let mut g = Rng::new(5);
    for _ in 0..5000 {
        for f in def.fields.iter() {
            let v = cascabel_testkit::field_value(f, &mut g);
            if !matches!(f.ty, FieldType::Enum { .. } | FieldType::Real) {
                per_field &= field_conforms(f, &v);
            }
        }
    }
    r.check("factory: field_value in bounds for every non-Enum field, 50,000 values (proved: in_bounds_by_construction)", per_field);
    let fac = Factory::new(def.clone());
    let base = fac.row(1).unwrap_or_else(|f| panic!("{}", f.detail));
    r.check("factory: row(seed) is deterministic", fac.row(1).map(|x| x.values.len() == base.values.len() && db_schema::values_eq(&x.values, &base.values)).unwrap_or(false));
    let edges = fac.boundaries(&base);
    r.check("factory: every boundary row conforms", edges.iter().all(|v| conforms(&def, &v.values)));
    let codes: BTreeSet<String> = edges.iter().map(|v| format!("{}:{}", v.field, v.how)).collect();
    r.check("factory: boundary rows reach title's max (80 letters) and hours' min (-5)", codes.contains("title:high") && codes.contains("hours:low") && edges.iter().any(|v| matches!(&v.values[0], Value::Text(t) if t.len() == 80)));
    let bad = fac.invalids(&base);
    r.check("factory: every invalid row is refused by the schema", bad.iter().all(|v| !conforms(&def, &v.values)));
    let bad_codes: BTreeSet<String> = bad.iter().map(|v| format!("{}:{}", v.field, v.how)).collect();
    for want in ["title:too_short", "title:too_long", "hours:below_min", "hours:above_max", "state:not_in_enum", "done:wrong_type", "blob:too_long", "parent:below_min", "title:missing"] {
        r.check(&format!("factory: invalid variant {}", want), bad_codes.contains(want));
    }
    r.check("factory: big's extremes have no below_min/above_max variant (no i64 beyond)", !bad_codes.contains("big:below_min") && !bad_codes.contains("big:above_max"));
    r.check("factory: boundary_row out of range is None", boundary_row(&def, &base.values, 99, Edge::Low).is_none() && invalid_row(&def, &base.values, 99, Breach::Missing).is_none());
    r.check("factory: an unsatisfiable entity gives NoRow", Factory::new(EntityDef { name: "x".to_string(), fields: vec![field("a", FieldType::Int { min: 5, max: 1 }, false)], uniques: vec![], checks: vec![] }).row(0).err().map(|f| f.error == KitError::NoRow).unwrap_or(false));
    r.check("factory: with() keeps only conforming overrides", fac.with(&base, "hours", Value::Int(41)).is_err() && fac.with(&base, "hours", Value::Int(40)).is_ok());
    r.check("edges and breaches: codes", EDGES.len() == 3 && BREACHES.len() == 7 && Edge::Null.code() == "null" && Breach::WrongType.code() == "wrong_type");

    // ------------------------------------------------------------ the expected outcome
    r.check("expect: no session is unauthenticated whatever the decision", expect(false, true, true) == Expect::Unauthenticated);
    r.check("expect: another account is hidden even when a rule would allow", expect(true, false, true) == Expect::Hidden);
    r.check("expect: allowed / forbidden in the account", expect(true, true, true) == Expect::Allowed && expect(true, true, false) == Expect::Forbidden);

    // ------------------------------------------------------------ HTML tree
    let page = cascabel::view::document("T", vec![], vec![el(Tag::Main, Attrs::new().set(cascabel::AttrName::Class, b"a b"), vec![
        el(Tag::P, Attrs::new().set(cascabel::AttrName::Id, b"x"), vec![text("1 < 2 & \"q\"")]),
        cascabel::view::void(cascabel::VoidTag::Input, Attrs::new().flag(cascabel::Flag::Required, true).set(cascabel::AttrName::Name, b"title")),
    ])]);
    match Doc::parse(page.as_bytes()) {
        Ok(doc) => {
            r.check("html: a typed page parses; one main", doc.find(&Sel::tag(Tag::Main)).len() == 1);
            r.check("html: class selector matches one word", doc.find(&Sel::tag(Tag::Main).attr(cascabel::AttrName::Class, "b")).len() == 1);
            r.check("html: entities are decoded in text", doc.one(&Sel::id("x")).map(|id| doc.text(id) == "1 < 2 & \"q\"").unwrap_or(false));
            r.check("html: void element with a flag", doc.find(&Sel::void(cascabel::VoidTag::Input).flag(cascabel::Flag::Required).attr(cascabel::AttrName::Name, "title")).len() == 1);
            r.check("html: with_text", doc.find(&Sel::tag(Tag::P).with_text("1 <")).len() == 1 && doc.find(&Sel::tag(Tag::P).with_text("zzz")).is_empty());
            r.check("html: expect_count failure is Element", doc.expect_count(&Sel::tag(Tag::Li), 1).err().map(|f| f.error == KitError::Element).unwrap_or(false));
        }
        Err(f) => r.fail("html: a typed page parses", f),
    }
    for bad in ["<p><b></p>", "<p>", "<p a=\"x>", "< p>"] {
        r.check(&format!("html: {:?} is refused as NotHtml", bad), Doc::parse(bad.as_bytes()).err().map(|f| f.error == KitError::NotHtml).unwrap_or(false));
    }
    r.check("html: script text is raw", Doc::parse(b"<script>if (a < b) {}</script>").map(|d| d.text(1) == "if (a < b) {}").unwrap_or(false));

    // ------------------------------------------------------------ the client, on the notes app
    let (client, rows) = notes_app(locate);
    r.check("secure router: body_limit is the declared one", client.router().body_limit() == NOTES_BODY_LIMIT);
    let how = sign_in();
    let ann = client.sign_in(&how, "ann");
    r.check("client: ann signs in through the app's route", ann.is_ok());
    r.check("client: a wrong password gives SignIn", client.sign_in(&SignIn { secret: "no".to_string(), ..sign_in() }, "ann").err().map(|f| f.error == KitError::SignIn).unwrap_or(false));
    if let Ok(ann) = ann {
        let home = client.as_(&ann).get(&root().href());
        r.case("client: GET / as ann is 200 and shows 0 notes", || {
            home.expect_status(200)?;
            let doc = home.html()?;
            doc.expect_text(doc.one(&Sel::tag(Tag::P))?, "0 notes")
        });
        r.case("client: GET / anonymously is 303 to the sign-in page", || client.anonymous().get(&root().href()).expect_redirect(&root().lit("login").href()).map(|_| ()));
        r.case("client: note_create as ann returns an id", || {
            let resp = client.as_(&ann).call(create_proc().sig(), &Args::for_proc(create_proc().sig()).str("title", "hello"))?;
            let rec = resp.proc_ok(create_proc().sig())?;
            if rec.int(0) == 1 { Ok(()) } else { Err(Failure::new(KitError::Json, format!("id {}", rec.int(0)))) }
        });
        r.check("client: unset arguments are refused before sending (ArgsShape)", client.as_(&ann).call(create_proc().sig(), &Args::for_proc(create_proc().sig())).err().map(|f| f.error == KitError::ArgsShape).unwrap_or(false));
        r.check("client: an unknown argument name is ArgsShape", client.as_(&ann).call(delete_proc().sig(), &Args::for_proc(delete_proc().sig()).int("id", 1).int("nope", 2)).err().map(|f| f.error == KitError::ArgsShape).unwrap_or(false));
        r.check("client: an out-of-bounds argument is ArgsShape", Args::for_proc(delete_proc().sig()).int("id", 0).record().err().map(|f| f.error == KitError::ArgsShape).unwrap_or(false));
        r.case("client: a raw body missing its field is 422 required", || {
            let resp = client.as_(&ann).call_raw_json(delete_proc().sig(), "{}");
            let issues = resp.issues()?;
            if issues.iter().any(|(f, c)| f == "id" && c == "required") { Ok(()) } else { Err(Failure::new(KitError::Procedure, format!("{:?}", issues))) }
        });
        r.case("client: deleting a missing note is refused not_found", || client.as_(&ann).call(delete_proc().sig(), &Args::for_proc(delete_proc().sig()).int("id", 99))?.expect_refused("not_found"));
        r.case("client: expect_status reports the body as counterexample", || match client.anonymous().get_raw("/nope").expect_status(200) {
            Err(f) if f.error == KitError::Status && f.detail.contains("404") => Ok(()),
            _ => Err(Failure::new(KitError::Status, "no Status failure".to_string())),
        });
    }

    // ------------------------------------------------------------ the policy matrix
    let m = notes_matrix(&client, &rows);
    let mut mr = Report::new("matrix (correct app)");
    let matrix_rows = m.run(&client, &how, &mut mr);
    r.check(&format!("matrix: the correct app agrees in every case ({} rows: {})", matrix_rows.len(), mr.summary()), mr.count(CaseOutcome::Fail) == 0 && matrix_rows.len() == 18);
    r.check("matrix: each relation appears", [cascabel_testkit_shell::Relation::Own, cascabel_testkit_shell::Relation::SameAccount, cascabel_testkit_shell::Relation::OtherAccount, cascabel_testkit_shell::Relation::Anonymous, cascabel_testkit_shell::Relation::Collection].iter().all(|rel| matrix_rows.iter().any(|x| x.relation == *rel)));
    r.check("matrix: ben may delete his own note but not ann's", matrix_rows.iter().any(|x| x.subject == "ben" && x.relation == cascabel_testkit_shell::Relation::Own && x.observed == Expect::Allowed)
        && matrix_rows.iter().any(|x| x.subject == "ben" && x.relation == cascabel_testkit_shell::Relation::SameAccount && x.registration.ends_with("note_delete") && x.observed == Expect::Forbidden));
    r.check("matrix: the review table lists every guarded registration", m.table().contains("`POST /_cascabel/rpc/note_delete` | note.delete (on the object) | object call"));
    let unprobed = Matrix::<Notes>::new(&client.router().access().map(|a| a.clone()).unwrap_or_else(|| panic!("access")), &rows);
    let mut ur = Report::new("matrix (no probes)");
    unprobed.principal(PEOPLE[0]).run(&client, &how, &mut ur);
    r.check("matrix: a guarded registration with no probe is a skip with code unprobed, never a pass", ur.count(CaseOutcome::Skip) == 3 && ur.cases.iter().filter(|c| c.outcome == CaseOutcome::Skip).all(|c| c.error == Some(KitError::Unprobed)));
    for (name, locator, want) in [("locator ignores the account", locate_any_account as fn(&Notes, i64) -> Option<Located>, 3usize), ("locator forgets the owner", locate_no_owner, 1usize)] {
        let (bc, brows) = notes_app(locator);
        let mut br = Report::new(name);
        let rows = notes_matrix(&bc, &brows).run(&bc, &how, &mut br);
        let bad: Vec<String> = rows.iter().filter(|x| !x.agrees()).map(|x| format!("{} {} {}->{}", x.subject, x.relation.code(), x.expected.code(), x.observed.code())).collect();
        r.check(&format!("matrix: planted bug ({}) caught: {} disagreeing cases [{}]", name, bad.len(), bad.join(", ")), bad.len() >= want && br.count(CaseOutcome::Fail) == bad.len());
    }

    // ------------------------------------------------------------ the widget driver
    let c = counter();
    match Widget::new(&c, vec![W::Int(0), W::Str(Vec::new())]) {
        Ok(mut w) => {
            r.case("widget: three clicks count to 3 and the view shows it", || {
                w.click("inc")?.click("inc")?.click("inc")?;
                w.expect_field("count", &W::Int(3))?;
                let doc = w.view()?;
                doc.expect_text(doc.one(&Sel::tag(Tag::Button))?, "3")
            });
            r.check("widget: an undeclared message is Message", w.click("nope").err().map(|f| f.error == KitError::Message).unwrap_or(false));
            r.check("widget: a payload of the wrong kind is Message", w.send("inc", Arg::Int(1)).err().map(|f| f.error == KitError::Message).unwrap_or(false));
            r.case("widget: an error message sets the note", || {
                w.send("failed", Arg::Err(ErrArg { code: 4, issues: vec![] }))?;
                w.expect_field("note", &W::Str(b"failed".to_vec()))
            });
            r.check("widget: a wrong expectation is Widget with the model as counterexample", w.expect_field("count", &W::Int(9)).err().map(|f| f.error == KitError::Widget && f.detail.contains("inc")).unwrap_or(false));
        }
        Err(f) => r.fail("widget: the counter's model", f),
    }
    r.check("widget: values that do not fit the fields are refused", Widget::new(&c, vec![W::Bool(true)]).is_err());

    // ------------------------------------------------------------ report and describe
    let mut demo = Report::new("demo");
    demo.check("a", true);
    demo.fail("b", Failure::new(KitError::Status, "status 500 | x".to_string()));
    demo.skip("c", KitError::Unprobed, "no probe");
    let json = demo.to_json();
    r.check("report: JSON decodes and counts 1/1/1", cascabel::cascabel_json::decode(&json).is_ok() && String::from_utf8_lossy(&json).contains("\"passed\":1,\"failed\":1,\"skipped\":1"));
    r.check("report: Markdown lists failures and skips, escaped", demo.to_markdown().contains("| b | fail | status | status 500 \\| x |") && demo.exit_code() == 1);
    let plan = Plan::new("notes").entity(&fac).matrix(&m).widget("counter", &["inc", "inc", "inc", "failed"]).property("x < 777 is falsified");
    let d = describe(&plan);
    r.check("describe: Markdown shows proved-by-construction fields and matrix coverage", d.markdown.contains("| title | Text 1..=80 bytes | by construction (proved) |") && d.markdown.contains("| state | Enum [open, closed] | by the conforms filter (proved) |") && d.markdown.contains("| `POST /_cascabel/rpc/note_delete` | note.delete (on the object) | yes |"));
    r.check("describe: JSON decodes", cascabel::cascabel_json::decode(&d.json).is_ok());
    let codes: BTreeSet<&str> = KitError::ALL.iter().map(|e| e.code()).collect();
    r.check("errors: 17 distinct stable codes", codes.len() == KitError::ALL.len() && KitError::ALL.len() == 17);

    // ------------------------------------------------------------ out
    for c in r.cases.iter().filter(|c| c.outcome != CaseOutcome::Pass) {
        println!("{} {}: {} {}", c.outcome.code().to_uppercase(), c.name, c.error.map(|e| e.code()).unwrap_or(""), c.counterexample);
    }
    if let Some(i) = args.iter().position(|a| a == "--json") {
        if let Some(path) = args.get(i + 1) {
            let _ = std::fs::write(path, r.to_json());
        }
    }
    println!("{}", r.summary());
    std::process::exit(r.exit_code());
}
