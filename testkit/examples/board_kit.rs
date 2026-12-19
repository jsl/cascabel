//! board_kit: the `examples/board` app tested through the kit, in process, against the
//! board's own source (`mod board`, which check-with-rattle.sh copies from
//! examples/board/src/main.rs with its top-level items made `pub`; nothing else changes).
//!
//!   board_kit [--json PATH] [--plan PATH]   the report as JSON; the plan (describe) as Markdown

mod board;

use cascabel::client_expr::wire::ProcSig;
use cascabel::client_expr::{Arg, ErrArg, Value as W};
use cascabel::{AttrName, Flag, Tag};
use cascabel_authz::{Hmac, Secret};
use cascabel_testkit_shell::html::Sel;
use cascabel_testkit_shell::matrix::{Create, Matrix, Principal, Probe};
use cascabel_testkit_shell::prop::for_all_ints;
use cascabel_testkit_shell::report::{describe, CaseOutcome, Plan, Report};
use cascabel_testkit_shell::{Args, Factory, FactoryRow, Failure, KitError, Session, SignIn, TestClient, TestResponse, Widget};
use db_schema::Value;

/// The board's demo users, as its `users()` declares them.
const PEOPLE: [Principal; 3] = [
    Principal { user: "alice", role: "admin", account: 1, principal: 1 },
    Principal { user: "bob", role: "member", account: 1, principal: 2 },
    Principal { user: "carol", role: "member", account: 2, principal: 3 },
];

/// A factory row of `card` with a title no other test uses (titles are unique per account).
fn card(cards: &Factory, seed: u64) -> Result<Vec<Value>, Failure> {
    let row = cards.row(seed)?;
    Ok(cards.with(&row, "title", Value::Text(format!("card {}", seed)))?.values)
}

fn call(kit: &TestClient<board::App>, s: &Session, sig: &ProcSig, args: Args) -> Result<TestResponse, Failure> {
    kit.as_(s).call(sig, &args)
}

fn create_args(seed: u64) -> Args {
    let f = Factory::new(board::card_def());
    let (p, _) = board::plans_for_router();
    let c = board::create_proc(&p);
    match card(&f, seed) {
        Ok(v) => f.args(&v, c.sig()),
        Err(_) => Args::for_proc(c.sig()),
    }
}

fn update_args(id: i64, seed: u64) -> Args {
    let f = Factory::new(board::card_def());
    let (_, ep) = board::plans_for_router();
    let u = board::update_proc(&ep);
    match card(&f, seed) {
        Ok(v) => f.args(&v, u.sig()).int("id", id),
        Err(_) => Args::for_proc(u.sig()),
    }
}

fn make_card(kit: &TestClient<board::App>, s: &Session, seed: u64) -> Result<i64, Failure> {
    let (p, _) = board::plans_for_router();
    let create = board::create_proc(&p);
    let resp = kit.as_(s).call(create.sig(), &create_args(seed))?;
    Ok(resp.proc_ok(create.sig())?.int(0))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut r = Report::new("board through the test kit");

    // The app exactly as the board builds it (its self-check key and password).
    let (plan, edit_plan) = board::plans_for_router();
    let builder = board::registrations(board::access(Hmac::new(board::TEST_KEY), 3600, false), &plan, &edit_plan, false);
    let rows = builder.table().to_vec();
    let router = match builder.build() {
        Ok(router) => router,
        Err(issues) => panic!("board router: {:?}", issues),
    };
    let state = board::app(&router, board::users(Secret::new(board::TEST_PASSWORD.to_vec())), false);
    let kit = TestClient::new(router, state);
    let how = SignIn {
        path: board::routes::login().href(),
        user: board::login_form::USER,
        password: board::login_form::PASSWORD,
        secret: String::from_utf8_lossy(board::TEST_PASSWORD).to_string(),
    };
    let cards = Factory::new(board::card_def());
    let create = board::create_proc(&plan);
    let alice = match kit.sign_in(&how, "alice") {
        Ok(s) => s,
        Err(f) => {
            println!("FAIL sign in: {}", f.detail);
            std::process::exit(1);
        }
    };

    // ------------------------------------------------------------ factory rows through the form procedure
    let mut made = 0;
    for seed in 1..=20u64 {
        r.case(&format!("card_create accepts factory row {} and the board shows it", seed), || {
            let values = card(&cards, seed)?;
            let id = call(&kit, &alice, create.sig(), cards.args(&values, create.sig()))?.proc_ok(create.sig())?.int(0);
            made += 1;
            let doc = kit.as_(&alice).fragment(&board::routes::cards().href()).html()?;
            let title = cards.shown(&values, "title")?;
            let shown = doc.find(&Sel::tag(Tag::Li).attr(AttrName::Class, "card").with_text(&title)).len();
            if shown == 1 && id > 0 { Ok(()) } else { Err(Failure::new(KitError::Element, format!("card {:?} (id {}) shown {} times", title, id, shown))) }
        });
    }
    r.check(&format!("{} factory cards created and shown", made), made == 20);
    // Boundary rows: every form field at its edges (where the row still conforms) is accepted.
    let base = FactoryRow { seed: 100, values: card(&cards, 100).unwrap_or_else(|f| panic!("{}", f.detail)) };
    for (i, v) in cards.boundaries(&base).into_iter().enumerate() {
        if create.sig().args().index_of(v.field.as_bytes()).is_none() {
            continue; // account and owner: the TenantTable sets them, the form does not carry them
        }
        let mut values = v.values.clone();
        if v.field != "title" {
            values[0] = Value::Text(format!("edge {}", i));
        }
        r.case(&format!("card_create accepts boundary {}={}", v.field, v.how), || {
            call(&kit, &alice, create.sig(), cards.args(&values, create.sig()))?.proc_ok(create.sig()).map(|_| ())
        });
    }
    // Invalid rows: each breach a form can carry is refused with an issue on that field.
    for v in cards.invalids(&base).into_iter() {
        if create.sig().args().index_of(v.field.as_bytes()).is_none() || !["below_min", "above_max", "too_short", "too_long", "not_in_enum"].contains(&v.how) {
            continue;
        }
        r.case(&format!("card_create refuses invalid {}={} with an issue on {}", v.field, v.how, v.field), || {
            let resp = match call(&kit, &alice, create.sig(), cards.args(&v.values, create.sig())) {
                Ok(resp) => resp,
                // The procedure's own wire bounds refuse it before it is sent: also a refusal.
                Err(f) if f.error == KitError::ArgsShape => return Ok(()),
                Err(f) => return Err(f),
            };
            resp.expect_status(422)?;
            let issues = resp.issues()?;
            if issues.iter().any(|(f, _)| *f == v.field) { Ok(()) } else { Err(Failure::new(KitError::Procedure, format!("issues {:?}", issues))) }
        });
    }

    // ------------------------------------------------------------ a property through the server
    let out = for_all_ints(77, 60, -20, 20, |p| {
        let mut values = base.values.clone();
        values[0] = Value::Text(format!("priority {}", p));
        values[3] = Value::Int(p);
        let accepted = match call(&kit, &alice, create.sig(), cards.args(&values, create.sig())) {
            Ok(resp) => resp.status() == 200 || resp.issues().map(|i| i.iter().any(|(_, c)| c == "not_unique")).unwrap_or(false),
            Err(_) => false,
        };
        accepted == (1..=5).contains(&p)
    });
    r.case("property: card_create accepts a priority exactly when it is 1..=5 (60 seeded cases)", || out.clone().into_result("priority").map(|_| ()));

    // ------------------------------------------------------------ the policy matrix
    let access = kit.router().access().map(|a| a.clone()).unwrap_or_else(|| panic!("no access"));
    let mut matrix = Matrix::new(&access, &rows);
    for p in PEOPLE.iter() {
        matrix = matrix.principal(*p);
    }
    let maker: Create<board::App> = Box::new(make_card);
    let matrix = matrix
        .objects(maker)
        .probe("GET /", Probe::Page { href: board::routes::home().href() })
        .probe("GET /cards", Probe::Page { href: board::routes::cards().href() })
        .probe("POST /_cascabel/rpc/card_create", Probe::Collection { sig: create.sig().clone(), args: Box::new(|seed| create_args(seed + 5000)) })
        .probe("POST /_cascabel/rpc/card_update", Probe::Object { sig: board::update_proc(&edit_plan).sig().clone(), args: Box::new(|id, seed| update_args(id, seed + 9000)) })
        .probe("POST /_cascabel/rpc/card_move", Probe::Object { sig: board::move_proc().sig().clone(), args: Box::new(|id, _| Args::for_proc(board::move_proc().sig()).int("id", id).str("lane", "done")) })
        .probe("POST /_cascabel/rpc/card_delete", Probe::Object { sig: board::delete_proc().sig().clone(), args: Box::new(|id, _| Args::for_proc(board::delete_proc().sig()).int("id", id)) })
        .probe("STREAM cards", Probe::Stream { chan: board::cards_channel().sig().clone() });
    let cases = matrix.run(&kit, &how, &mut r);
    let disagree = cases.iter().filter(|c| !c.agrees()).count();
    r.check(&format!("policy matrix: {} cases, {} disagree", cases.len(), disagree), disagree == 0 && cases.len() > 40);

    // ------------------------------------------------------------ the card_actions widget
    let actions = board::actions_island();
    match Widget::new(&actions, vec![W::Int(7), W::Str(b"todo".to_vec()), W::Bool(false), W::Str(Vec::new())]) {
        Ok(mut w) => {
            r.case("widget card_actions: Move to done calls card_move {id 7, lane done} and goes busy", || {
                w.click("to_done")?;
                w.expect_field("busy", &W::Bool(true))?;
                let calls = w.calls();
                let ok = calls.len() == 1 && matches!(calls[0].as_slice(), [W::Int(7), W::Str(l)] if l.as_slice() == b"done");
                // The effect names the procedure by its index in the island's table.
                let to_move = w.effects().iter().any(|e| e.starts_with("[\"call\",0,")) && actions.procs()[0].name().as_bytes() == b"card_move";
                if ok && to_move { Ok(()) } else { Err(Failure::new(KitError::Widget, format!("{} calls, effects {:?}", calls.len(), w.effects()))) }
            });
            r.case("widget card_actions: while busy, a second click calls nothing", || {
                w.click("to_doing")?;
                if w.calls().is_empty() { Ok(()) } else { Err(Failure::new(KitError::Widget, format!("{} calls while busy", w.calls().len()))) }
            });
            r.case("widget card_actions: a conflict shows its message; the card's own lane button stays hidden", || {
                w.send("failed", Arg::Err(ErrArg { code: 4, issues: vec![] }))?;
                w.expect_field("busy", &W::Bool(false))?;
                w.expect_field("err", &W::Str(b"Nothing to change.".to_vec()))?;
                let doc = w.view()?;
                doc.expect_text(doc.one(&Sel::any().attr(AttrName::Role, "status"))?, "Nothing to change.")?;
                let own = doc.one(&Sel::tag(Tag::Button).with_text("Move to todo"))?;
                if doc.has_flag(own, Flag::Hidden) { Ok(()) } else { Err(Failure::new(KitError::Widget, "Move to todo is not hidden on a todo card".to_string())) }
            });
        }
        Err(f) => r.fail("widget card_actions: model", f),
    }

    // ------------------------------------------------------------ out
    for c in r.cases.iter().filter(|c| c.outcome != CaseOutcome::Pass) {
        println!("{} {}: {} {}", c.outcome.code().to_uppercase(), c.name, c.error.map(|e| e.code()).unwrap_or(""), c.counterexample);
    }
    let plan = Plan::new("board")
        .entity(&cards)
        .matrix(&matrix)
        .widget("card_actions", &["to_done", "to_doing", "failed(conflict)"])
        .property("card_create accepts a priority exactly when it is 1..=5");
    for (flag, bytes) in [("--json", r.to_json()), ("--plan", describe(&plan).markdown.into_bytes())] {
        if let Some(i) = args.iter().position(|a| a == flag) {
            if let Some(path) = args.get(i + 1) {
                let _ = std::fs::write(path, bytes);
            }
        }
    }
    println!("{}", r.summary());
    std::process::exit(r.exit_code());
}
