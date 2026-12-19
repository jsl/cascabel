//! Self-check of cascabel_lists and cascabel_lists_web (Rust dialect; run as `lists_check`).
//!
//! What the proofs do not cover is checked here, with counted checks:
//! - declarations: a good one is accepted, and every `DeclCode` is produced by a bad one;
//! - the query codec: fixed cases, every `QueryCode`, and on random query strings that every
//!   accepted query prints and parses back to itself (`parse ∘ print = id` on parsed queries);
//! - statements: the tenant comparison is first, missing or unexpected tenants are refused,
//!   no caller text reaches the SQL (`db_query::render` with hostile values);
//! - keyset paging against the in-memory backend (and SQLite when built with
//!   `--feature lists_check/sqlite`) with a few thousand rows: for every sort key, direction,
//!   page size and filter, the pages joined equal the brute-force answer (no overlap, no gap),
//!   and offset pages agree;
//! - cursors: every one-character change, a cursor of another order, list or key are refused;
//! - CSV: golden encodings, neutralisation, `parse_csv(encode(rows))` on random cells, and the
//!   parser on random bytes (total: no panic);
//! - the HTML table (escaping, sort links, pager) and `describe` (Markdown and JSON).

use std::sync::Arc;

use cascabel_authz::{authorize, issue_session, open_session, own_collection, Hmac, Policy, Rule, Subject, Tenant};
use cascabel_lists::{
    empty, encode, like_escape, list, neutralise, parse, parse_csv, prefix_upper, print, query_eq, statement, Cell, Cond,
    CsvError, DeclCode, Kind, ListDecl, ListError, ListQuery, Page, QueryCode, SortKey, MAX_IN, MAX_TERM,
};
use cascabel_lists_web::{describe_json, describe_markdown, export_csv, fetch, href, table, WebError};
use cascabel_core::PathBuilder;
use db_query::{render, store, Backend, Connection, DbError, Filter, MigratePolicy, OpenMode, Select, Statement};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, Row, Schema, Value};

struct Checks {
    passed: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            if self.failed < 40 {
                println!("FAIL {}", what);
            }
        }
    }
}

/// xorshift64*, for reproducible random inputs.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(2685821657736338717)
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next() % n
        }
    }
    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.below(xs.len() as u64) as usize]
    }
}

// ---- the test schema: cards with a tenant column ------------------------------------------------

const ACCOUNT: usize = 0;
const TITLE: usize = 1;
const STATE: usize = 2;
const DUE: usize = 3;
const POINTS: usize = 4;
const PINNED: usize = 5;
const NOTE: usize = 6;

fn field(name: &str, ty: FieldType, nullable: bool) -> FieldDef {
    FieldDef { name: name.to_string(), ty, nullable, default: None }
}

fn card_schema() -> Schema {
    let card = EntityDef {
        name: "card".to_string(),
        fields: vec![
            field("account", FieldType::Int { min: 1, max: 1_000_000 }, false),
            field("title", FieldType::Text { min_len: 1, max_len: 80 }, false),
            field("state", FieldType::Enum { names: vec!["todo".into(), "doing".into(), "done".into()] }, false),
            field("due", FieldType::Int { min: 0, max: 100_000 }, false),
            field("points", FieldType::Int { min: 0, max: 13 }, true),
            field("pinned", FieldType::Bool, false),
            field("note", FieldType::Text { min_len: 0, max_len: 200 }, false),
        ],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    match Schema::new(vec![card]) {
        Ok(s) => s,
        Err(_) => panic!("card schema"),
    }
}

fn cards_decl(schema: &Schema) -> ListDecl {
    let d = list("cards", 0)
        .tenant(ACCOUNT)
        .filter(TITLE)
        .filter(STATE)
        .filter(DUE)
        .filter(PINNED)
        .filter(POINTS)
        .sort(TITLE)
        .sort(STATE)
        .sort(DUE)
        .search(TITLE)
        .search(NOTE)
        .page_size(10, 50)
        .default_sort(SortKey::Field(DUE), false)
        .csv()
        .finish(schema);
    match d {
        Ok(d) => d,
        Err(e) => panic!("cards decl refused: {}", e.iter().map(|i| i.code.code()).collect::<Vec<_>>().join(" ")),
    }
}

fn subject(key: &Hmac, principal: u64, account: u64) -> Subject {
    let cookie = issue_session(key, &[7u8; 16], principal, account, 1, 2000);
    match open_session(key, &cookie, 1000) {
        Some(o) => o.subject(),
        None => panic!("test subject"),
    }
}

fn tenant_of(key: &Hmac, account: u64) -> Tenant {
    let s = subject(key, 9, account);
    let policy = Policy::new(vec![Rule { resource: 1, action: 1, role: 1, owner_only: false }]);
    match authorize(&policy, s, own_collection(&s, 1, 1)) {
        Some(a) => a.tenant(),
        None => panic!("test tenant"),
    }
}

fn pairs(text: &str) -> Vec<(String, String)> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split('&')
        .map(|p| match p.find('=') {
            Some(i) => (p[..i].to_string(), p[i + 1..].to_string()),
            None => (p.to_string(), String::new()),
        })
        .collect()
}

fn parse_text(decl: &ListDecl, text: &str) -> Result<ListQuery, Vec<QueryCode>> {
    parse(decl, &pairs(text)).map_err(|issues| issues.iter().map(|i| i.code).collect())
}

// ---- declarations -------------------------------------------------------------------------------

fn decl_checks(c: &mut Checks, schema: &Schema) {
    let _ = cards_decl(schema);
    c.check(true, "cards decl accepted");
    let bad: Vec<(cascabel_lists::ListBuilder, DeclCode)> = vec![
        (list("Cards", 0), DeclCode::BadName),
        (list("cards", 3), DeclCode::UnknownEntity),
        (list("cards", 0).filter(99), DeclCode::UnknownField),
        (list("cards", 0).sort(DUE).sort(DUE), DeclCode::Duplicate),
        (list("cards", 0).sort(POINTS), DeclCode::NotSortable),
        (list("cards", 0).search(DUE), DeclCode::NotSearchable),
        (list("cards", 0).search(1).search(6).search(1).search(6).search(1).search(6).search(1).search(6).search(1), DeclCode::TooManySearch),
        (list("cards", 0).page_size(0, 10), DeclCode::PageBounds),
        (list("cards", 0).page_size(20, 10), DeclCode::PageBounds),
        (list("cards", 0).page_size(10, 501), DeclCode::PageBounds),
        (list("cards", 0).tenant(TITLE), DeclCode::TenantField),
        (list("cards", 0).tenant(POINTS), DeclCode::TenantField),
        (list("cards", 0).tenant(ACCOUNT).filter(ACCOUNT), DeclCode::TenantExposed),
        (list("cards", 0).hide(DUE).sort(DUE), DeclCode::HiddenExposed),
        (list("cards", 0).default_sort(SortKey::Field(DUE), true), DeclCode::DefaultSort),
        (list("cards", 0).hide(0).hide(1).hide(2).hide(3).hide(4).hide(5).hide(6), DeclCode::NoColumns),
        (list("cards", 0).columns(&[9]), DeclCode::UnknownField),
        (list("cards", 0).columns(&[DUE]).columns(&[DUE]), DeclCode::Duplicate),
        (list("cards", 0).hide(NOTE).columns(&[NOTE]), DeclCode::HiddenExposed),
        (list("cards", 0).tenant(ACCOUNT).columns(&[ACCOUNT]), DeclCode::TenantExposed),
        (list("cards", 0).columns(&[]), DeclCode::NoColumns),
    ];
    for (b, code) in bad {
        match b.finish(schema) {
            Ok(_) => c.check(false, &format!("decl {} accepted", code.code())),
            Err(issues) => c.check(issues.iter().any(|i| i.code == code), &format!("decl {} not reported", code.code())),
        }
    }
    // A Real or Blob field cannot be filtered; a field named like a parameter cannot be filtered.
    let odd = EntityDef {
        name: "odd".to_string(),
        fields: vec![field("size", FieldType::Int { min: 0, max: 9 }, false), field("blob", FieldType::Blob { max_len: 4 }, false)],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    let odd_schema = match Schema::new(vec![odd]) {
        Ok(s) => s,
        Err(_) => panic!("odd schema"),
    };
    let r1 = list("odd", 0).filter(1).finish(&odd_schema);
    c.check(matches!(&r1, Err(i) if i.iter().any(|x| x.code == DeclCode::NotFilterable)), "blob filter refused");
    let r2 = list("odd", 0).filter(0).finish(&odd_schema);
    c.check(matches!(&r2, Err(i) if i.iter().any(|x| x.code == DeclCode::ReservedName)), "reserved name refused");
    columns_checks(c, schema);
}

/// Declared columns: exactly those shown, in the declared order; a field that is not a column
/// may still be filtered and sorted; the permitted fields are reported in field order.
fn columns_checks(c: &mut Checks, schema: &Schema) {
    let d = match list("cards", 0).tenant(ACCOUNT).columns(&[DUE, TITLE]).filter(STATE).filter(TITLE).sort(STATE).finish(schema) {
        Ok(d) => d,
        Err(e) => panic!("columns decl refused: {}", e.iter().map(|i| i.code.code()).collect::<Vec<_>>().join(" ")),
    };
    c.check(d.shown() == &[DUE, TITLE][..], "columns: shown in the declared order");
    c.check(d.columns().iter().filter(|x| x.shown).count() == 2, "columns: only the declared columns are shown");
    c.check(d.filter_fields() == vec![TITLE, STATE] && d.sort_fields() == vec![STATE], "columns: filter_fields and sort_fields in field order");
    c.check(parse_text(&d, "state=todo&sort=-state").is_ok(), "columns: a field that is not a column may be filtered and sorted");
    let names: Vec<String> = cascabel_lists_web::shown(&d).iter().map(|x| x.name.clone()).collect();
    c.check(names == vec!["due".to_string(), "title".to_string()], "columns: the web shell shows them in order");
    let all = cards_decl(schema);
    c.check(all.shown() == &[TITLE, STATE, DUE, POINTS, PINNED, NOTE][..], "no columns declared: every field but the tenant, in field order");
    // Page sizes: the declared bounds hold for every parsed query (proved; spot-checked).
    for text in ["", "size=1", "size=50", "size=51", "size=0"] {
        if let Ok(q) = parse_text(&all, text) {
            c.check(q.size() >= 1 && q.size() <= all.max_size() && all.max_size() <= 500, &format!("size bound for {:?}", text));
        }
    }
}

// ---- the codec ----------------------------------------------------------------------------------

fn codec_checks(c: &mut Checks, decl: &ListDecl) {
    let ok = [
        "",
        "state=todo",
        "state=todo&state=done",
        "due.min=3&due.max=40",
        "due.max=40&title.prefix=ab",
        "pinned=true",
        "pinned=false&points=3",
        "q=hello",
        "sort=-title",
        "sort=id&size=50",
        "page=3",
        "after=00ff",
        "state=&q=&sort=",
        "title=%3Cb%3E",
    ];
    for t in ok.iter() {
        match parse_text(decl, t) {
            Ok(q) => {
                let back = parse(decl, &print(decl, &q));
                c.check(matches!(&back, Ok(b) if query_eq(b, &q)), &format!("round trip of {:?}", t));
            }
            Err(codes) => c.check(false, &format!("{:?} refused: {:?}", t, codes.iter().map(|x| x.code()).collect::<Vec<_>>())),
        }
    }
    let state_twice = parse_text(decl, "state=todo&state=done");
    c.check(matches!(&state_twice, Ok(q) if matches!(q.conds(), [Cond::In { field: STATE, values }] if values.len() == 2)), "repeated key is In");
    let default_sort = parse_text(decl, "");
    c.check(matches!(&default_sort, Ok(q) if q.sort() == SortKey::Field(DUE) && !q.desc() && q.size() == 10 && *q.page() == Page::First), "defaults");
    c.check(print(decl, &empty(decl)).is_empty(), "the empty query prints nothing");
    let refused: [(&str, QueryCode); 17] = [
        ("colour=red", QueryCode::UnknownParam),
        ("note=x", QueryCode::UnknownParam),
        ("account=1", QueryCode::UnknownParam),
        ("state.min=1", QueryCode::UnknownParam),
        ("title.min=1", QueryCode::UnknownParam),
        ("due.prefix=1", QueryCode::UnknownParam),
        ("state.=todo", QueryCode::UnknownParam),
        ("sort=a&sort=b", QueryCode::DuplicateParam),
        ("due.min=1&due.min=2", QueryCode::DuplicateParam),
        ("due=x", QueryCode::Malformed),
        ("sort=note", QueryCode::Malformed),
        ("after=ZZ", QueryCode::Malformed),
        ("state=open", QueryCode::NotAllowed),
        ("due=100001", QueryCode::OutOfRange),
        ("size=51", QueryCode::OutOfRange),
        ("page=0", QueryCode::OutOfRange),
        ("after=00&page=2", QueryCode::PageConflict),
    ];
    for (t, code) in refused.iter() {
        match parse_text(decl, t) {
            Ok(_) => c.check(false, &format!("{:?} accepted", t)),
            Err(codes) => c.check(codes.contains(code), &format!("{:?} gave {:?}", t, codes.iter().map(|x| x.code()).collect::<Vec<_>>())),
        }
    }
    let long = format!("q={}", "x".repeat(MAX_TERM + 1));
    c.check(matches!(parse_text(decl, &long), Err(v) if v.contains(&QueryCode::TooLong)), "long search refused");
    let many: Vec<String> = (0..=MAX_IN).map(|i| format!("due={}", i)).collect();
    c.check(matches!(parse_text(decl, &many.join("&")), Err(v) if v.contains(&QueryCode::TooManyValues)), "too many values refused");
    let several = parse_text(decl, "colour=red&due=x&size=0");
    c.check(matches!(&several, Err(v) if v.len() == 3), "every issue is reported");

    // Random query strings, valid and not: whatever parses, prints back to itself.
    let keys = ["state", "due", "due.min", "due.max", "title", "title.prefix", "pinned", "points", "q", "sort", "size", "page", "after", "zz", "note"];
    let values = ["todo", "done", "doing", "1", "13", "0", "-3", "40", "true", "false", "a", "Ab", "é", "=1+1", "-due", "title", "-id", "", "0a0b", "x y", "50"];
    let mut rng = Rng(0x5eed_1157);
    let (mut accepted, mut rejected) = (0u64, 0u64);
    for _ in 0..20000 {
        let n = rng.below(6) as usize;
        let mut ps = Vec::new();
        for _ in 0..n {
            ps.push((rng.pick(&keys).to_string(), rng.pick(&values).to_string()));
        }
        match parse(decl, &ps) {
            Ok(q) => {
                accepted += 1;
                let printed = print(decl, &q);
                let back = parse(decl, &printed);
                c.check(matches!(&back, Ok(b) if query_eq(b, &q)), &format!("random round trip {:?}", ps));
                // A printed query is canonical: printing it again gives the same pairs.
                if let Ok(b) = &back {
                    c.check(print(decl, b) == printed, "print is canonical");
                }
            }
            Err(issues) => {
                rejected += 1;
                c.check(!issues.is_empty(), "a refusal names an issue");
            }
        }
    }
    c.check(accepted > 1000 && rejected > 1000, "random queries cover both outcomes");
    println!("codec: {} random queries accepted and round-tripped, {} refused", accepted, rejected);
}

// ---- statements ---------------------------------------------------------------------------------

fn statement_checks(c: &mut Checks, schema: &Schema, decl: &ListDecl, key: &Hmac) {
    let t7 = tenant_of(key, 7);
    let q = match parse_text(decl, "state=todo&q=a") {
        Ok(q) => q,
        Err(_) => panic!("q"),
    };
    match statement(decl, &q, Some(&t7), key) {
        Ok(st) => {
            let first = match &st.filter {
                Filter::And(parts) => match parts.first() {
                    Some(Filter::Cmp { col: db_query::Col::Field(ACCOUNT), op: db_schema::CmpOp::Eq, value: Value::Int(7) }) => true,
                    _ => false,
                },
                _ => false,
            };
            c.check(first, "the tenant comparison comes first");
            c.check(st.limit == Some(11) && st.offset == 0, "limit is size + 1");
        }
        Err(e) => c.check(false, &format!("statement refused: {}", e.code())),
    }
    c.check(matches!(statement(decl, &q, None, key), Err(ListError::TenantRequired)), "no tenant: refused");
    let open = match list("open", 0).filter(STATE).finish(schema) {
        Ok(d) => d,
        Err(_) => panic!("open decl"),
    };
    let q_open = empty(&open);
    c.check(matches!(statement(&open, &q_open, Some(&t7), key), Err(ListError::TenantUnsupported)), "tenant on an unscoped list: refused");
    c.check(matches!(statement(&open, &q, None, key), Err(ListError::Mismatch)), "query of another list: refused");
    // Offset pages.
    let paged = parse_text(decl, "page=4&size=20");
    if let Ok(p) = paged {
        let st = statement(decl, &p, Some(&t7), key);
        c.check(matches!(&st, Ok(s) if s.offset == 60 && s.limit == Some(21)), "page 4 of 20 is offset 60");
    }
    // No caller text in SQL: hostile values render to the same SQL as harmless ones.
    let hostile = ["'; DROP TABLE card; --", "\" OR 1=1", "a%_\\", "\u{0}"];
    let base = render(schema, &Statement::Select(statement(decl, &parse_text(decl, "title=x&q=y").ok().unwrap(), Some(&t7), key).ok().unwrap()))
        .ok()
        .unwrap();
    for h in hostile.iter() {
        let pq = parse(decl, &[("title".to_string(), h.to_string()), ("q".to_string(), h.to_string())]);
        match pq {
            Ok(pq) => match statement(decl, &pq, Some(&t7), key) {
                Ok(st) => match render(schema, &Statement::Select(st)) {
                    Ok(r) => {
                        c.check(!r.sql.contains(h), "hostile text not in SQL");
                        c.check(r.sql.len() == base.sql.len(), "SQL shape independent of values");
                    }
                    Err(e) => c.check(false, &format!("render: {}", db_query::describe(&e))),
                },
                Err(_) => c.check(false, "hostile statement"),
            },
            Err(_) => c.check(false, "hostile parse"),
        }
    }
    // Prefix bounds.
    c.check(prefix_upper("ab").as_deref() == Some("ac"), "prefix_upper ab");
    c.check(prefix_upper("a\u{10FFFF}").as_deref() == Some("b"), "prefix_upper drops U+10FFFF");
    c.check(prefix_upper("\u{D7FF}").as_deref() == Some("\u{E000}"), "prefix_upper skips surrogates");
    c.check(prefix_upper("").is_none() && prefix_upper("\u{10FFFF}").is_none(), "prefix_upper unbounded");
    let words = ["a", "ab", "abc", "abd", "ac", "b", "a\u{10FFFF}", "a\u{10FFFF}z", "é", "éa", "ê", "", "aa"];
    for p in words.iter() {
        for w in words.iter() {
            let in_range = *w >= *p && prefix_upper(p).map_or(true, |u| *w < u.as_str());
            c.check(in_range == w.starts_with(p), &format!("prefix range of {:?} on {:?}", p, w));
        }
    }
    c.check(like_escape(b"50%_a\\b") == b"50\\%\\_a\\\\b".to_vec(), "like_escape");
}

// ---- keyset paging against a backend ------------------------------------------------------------

struct Card {
    id: i64,
    values: Vec<Value>,
}

fn int_of(v: &Value) -> i64 {
    match v {
        Value::Int(n) => *n,
        _ => i64::MIN,
    }
}

fn text_of(v: &Value) -> &str {
    match v {
        Value::Text(s) => s.as_str(),
        _ => "",
    }
}

/// Brute force: does `card` satisfy the query's conditions and search?
fn matches(q: &ListQuery, card: &Card, account: i64) -> bool {
    if int_of(&card.values[ACCOUNT]) != account {
        return false;
    }
    for cond in q.conds() {
        let ok = match cond {
            Cond::Eq { field, value } => match (value, &card.values[*field]) {
                (Value::Int(a), Value::Int(b)) => a == b,
                (Value::Text(a), Value::Text(b)) => a == b,
                _ => false,
            },
            Cond::In { field, values } => values.iter().any(|v| match (v, &card.values[*field]) {
                (Value::Int(a), Value::Int(b)) => a == b,
                (Value::Text(a), Value::Text(b)) => a == b,
                _ => false,
            }),
            Cond::Range { field, min, max } => match &card.values[*field] {
                Value::Int(v) => min.map_or(true, |m| *v >= m) && max.map_or(true, |m| *v <= m),
                _ => false,
            },
            Cond::Prefix { field, text } => text_of(&card.values[*field]).starts_with(text.as_str()),
        };
        if !ok {
            return false;
        }
    }
    match q.search() {
        Some(s) => text_of(&card.values[TITLE]).starts_with(s) || text_of(&card.values[NOTE]).starts_with(s),
        None => true,
    }
}

fn expected(q: &ListQuery, cards: &[Card], account: i64) -> Vec<i64> {
    let mut hits: Vec<&Card> = cards.iter().filter(|card| matches(q, card, account)).collect();
    hits.sort_by(|a, b| {
        let o = match q.sort() {
            SortKey::Id => a.id.cmp(&b.id),
            SortKey::Field(f) => match (&a.values[f], &b.values[f]) {
                (Value::Int(x), Value::Int(y)) => x.cmp(y),
                (Value::Text(x), Value::Text(y)) => x.as_bytes().cmp(y.as_bytes()),
                _ => std::cmp::Ordering::Equal,
            },
        };
        let o = if q.desc() { o.reverse() } else { o };
        o.then(a.id.cmp(&b.id))
    });
    hits.iter().map(|c| c.id).collect()
}

const TITLES: [&str; 12] = ["alpha", "beta", "=SUM(A1)", "a,b", "say \"hi\"", "line\nbreak", "é", "éclair", "ab", "abc", "+1", "@x"];
const NOTES: [&str; 6] = ["", "abc", "b-side", "zz", "-5", "a\r\nb"];

fn insert_cards<C: Connection>(c: &mut Checks, conn: &mut C, schema: &Schema, n: usize) -> Vec<Card> {
    let def = Arc::clone(schema.entity(0).unwrap());
    let states = ["todo", "doing", "done"];
    let mut rng = Rng(0xC0FFEE);
    let mut cards = Vec::new();
    for i in 0..n {
        let mut title = rng.pick(&TITLES).to_string();
        title.push_str(&format!(" {}", rng.below(40)));
        let values = vec![
            Value::Int(1 + (rng.below(3) as i64)),
            Value::Text(title),
            Value::Text(rng.pick(&states).to_string()),
            Value::Int(rng.below(30) as i64),
            if i % 5 == 0 { Value::Null } else { Value::Int(rng.below(14) as i64) },
            Value::Int(rng.below(2) as i64),
            Value::Text(rng.pick(&NOTES).to_string()),
        ];
        let mut cs = Changeset::for_insert(&def);
        for (f, v) in values.iter().enumerate() {
            cs.put(f, v.clone());
        }
        let row = match cs.validate() {
            Ok(r) => r,
            Err(_) => {
                c.check(false, "a generated card is invalid");
                continue;
            }
        };
        match store::insert(conn, schema, &row) {
            Ok(id) => cards.push(Card { id, values }),
            Err(e) => c.check(false, &format!("insert: {}", db_query::describe(&e))),
        }
    }
    cards
}

fn paging_suite<B: Backend>(c: &mut Checks, backend: B, label: &str, n: usize) {
    let schema = card_schema();
    let decl = cards_decl(&schema);
    let key = Hmac::new(b"a list cursor key for the self-check");
    let mut conn = match backend.connect(OpenMode::ReadWrite) {
        Ok(conn) => conn,
        Err(e) => panic!("{}: connect: {}", label, db_query::describe(&e)),
    };
    if let Err(e) = store::migrate(&mut conn, &schema, MigratePolicy::Safe) {
        panic!("{}: migrate: {}", label, db_query::describe(&e));
    }
    let cards = insert_cards(c, &mut conn, &schema, n);
    c.check(cards.len() == n, "every card inserted");
    let queries = [
        "", "sort=-due", "sort=title", "sort=-title", "sort=state", "sort=-state", "sort=id", "sort=-id",
        "state=todo", "state=todo&state=done&sort=-title", "due.min=10&due.max=20&sort=state", "title.prefix=a",
        "title.prefix=%C3%A9", "q=ab", "q=b&sort=-due", "pinned=true&sort=title", "points=3", "points=3&points=0&sort=-id",
    ];
    let mut pages_seen = 0u64;
    let mut rows_seen = 0u64;
    let mut select = |st: &Select| store::select(&mut conn, &schema, st);
    for account in [1i64, 2] {
        let tenant = tenant_of(&key, account as u64);
        for qt in queries.iter() {
            for size in [1u32, 7, 50] {
                let text = format!("{}{}size={}", qt.replace("%C3%A9", "é"), if qt.is_empty() { "" } else { "&" }, size);
                let q = match parse_text(&decl, &text) {
                    Ok(q) => q,
                    Err(codes) => {
                        c.check(false, &format!("{}: {:?} refused {:?}", label, text, codes.iter().map(|x| x.code()).collect::<Vec<_>>()));
                        continue;
                    }
                };
                let want = expected(&q, &cards, account);
                // Keyset: follow `next` to the end.
                let mut got: Vec<i64> = Vec::new();
                let mut current = q.clone();
                let mut guard = 0;
                loop {
                    guard += 1;
                    if guard > 5000 {
                        c.check(false, "keyset paging does not end");
                        break;
                    }
                    match fetch(&decl, &current, Some(&tenant), &key, &mut select) {
                        Ok(page) => {
                            pages_seen += 1;
                            c.check(page.rows.len() <= size as usize, "a page holds at most size rows");
                            for r in page.rows.iter() {
                                got.push(r.id());
                            }
                            match page.next {
                                Some(nq) => {
                                    c.check(!page.rows.is_empty(), "a next page follows a full one");
                                    current = nq;
                                }
                                None => break,
                            }
                        }
                        Err(e) => {
                            c.check(false, &format!("{}: fetch {:?}: {}", label, text, e.code()));
                            break;
                        }
                    }
                }
                rows_seen += got.len() as u64;
                c.check(got == want, &format!("{}: keyset pages of {:?} (account {}) = brute force ({} vs {})", label, text, account, got.len(), want.len()));
                // Offset pages agree on the first three pages.
                if size == 7 {
                    let mut off: Vec<i64> = Vec::new();
                    for p in 1..=3u64 {
                        if let Some(pq) = q.with_page_number(p) {
                            if let Ok(page) = fetch(&decl, &pq, Some(&tenant), &key, &mut select) {
                                for r in page.rows.iter() {
                                    off.push(r.id());
                                }
                            }
                        }
                    }
                    let k = off.len().min(want.len());
                    c.check(off.len() == want.len().min(21) && off[..k] == want[..k], &format!("{}: offset pages of {:?}", label, text));
                }
            }
        }
    }
    println!("{}: {} cards, {} pages, {} rows compared with brute force", label, n, pages_seen, rows_seen);

    // Cursors: tampering, another order, another list, another key.
    let t1 = tenant_of(&key, 1);
    let q = parse_text(&decl, "sort=title&size=5").ok().unwrap();
    let page = match fetch(&decl, &q, Some(&t1), &key, &mut select) {
        Ok(p) => p,
        Err(_) => panic!("first page"),
    };
    let next = page.next.expect("a second page");
    let token = match next.page() {
        Page::After(t) => t.clone(),
        _ => panic!("keyset next"),
    };
    c.check(statement(&decl, &next, Some(&t1), &key).is_ok(), "the issued cursor opens");
    let mut refused = 0;
    let bytes = token.as_bytes();
    for i in 0..bytes.len() {
        let mut t = bytes.to_vec();
        t[i] = if t[i] == b'0' { b'1' } else { b'0' };
        let tampered = parse(&decl, &[("sort".into(), "title".into()), ("size".into(), "5".into()), ("after".into(), String::from_utf8(t).unwrap())]);
        match tampered {
            Ok(tq) => {
                let r = statement(&decl, &tq, Some(&t1), &key);
                if matches!(r, Err(ListError::BadCursor)) {
                    refused += 1;
                }
            }
            Err(_) => refused += 1,
        }
    }
    c.check(refused == bytes.len(), &format!("every one-character change of a cursor refused ({} of {})", refused, bytes.len()));
    let other_order = parse(&decl, &[("sort".into(), "-title".into()), ("after".into(), token.clone())]).ok().unwrap();
    c.check(matches!(statement(&decl, &other_order, Some(&t1), &key), Err(ListError::BadCursor)), "cursor of another order refused");
    let other_key = Hmac::new(b"another key");
    c.check(matches!(statement(&decl, &next, Some(&t1), &other_key), Err(ListError::BadCursor)), "cursor under another key refused");
    let twin = list("twins", 0).tenant(ACCOUNT).filter(STATE).sort(TITLE).finish(&schema).ok().unwrap();
    let twin_q = parse(&twin, &[("sort".into(), "title".into()), ("after".into(), token.clone())]).ok().unwrap();
    c.check(matches!(statement(&twin, &twin_q, Some(&t1), &key), Err(ListError::BadCursor)), "cursor of another list refused");

    // CSV export of a tenant's rows parses back to the brute-force rows, neutralised.
    let q_all = parse_text(&decl, "sort=title").ok().unwrap();
    match export_csv(&decl, &q_all, Some(&t1), &key, 100_000, &mut select) {
        Ok(bytes) => match parse_csv(&bytes) {
            Ok(records) => {
                let want = expected(&q_all, &cards, 1);
                c.check(records.len() == want.len() + 1, "export has a header and every row");
                let mut ok = true;
                for (rec, id) in records.iter().skip(1).zip(want.iter()) {
                    let card = cards.iter().find(|k| k.id == *id).unwrap();
                    let title = neutralise(text_of(&card.values[TITLE]).as_bytes());
                    if rec[0] != id.to_string().into_bytes() || rec[1] != title {
                        ok = false;
                    }
                    if rec.iter().any(|f| matches!(f.first(), Some(b'=') | Some(b'+') | Some(b'@'))) {
                        ok = false;
                    }
                }
                c.check(ok, "exported records equal the rows, text neutralised");
            }
            Err(e) => c.check(false, &format!("export does not parse: {}", e.code())),
        },
        Err(e) => c.check(false, &format!("export: {}", e.code())),
    }
    c.check(matches!(export_csv(&decl, &q_all, Some(&t1), &key, 3, &mut select), Err(WebError::TooManyRows)), "export past its bound refused");
}

// ---- CSV ----------------------------------------------------------------------------------------

fn csv_checks(c: &mut Checks) {
    let rows = vec![
        vec![Cell::text(b"a"), Cell::text(b"b,c"), Cell::text(b"say \"hi\""), Cell::int(-5)],
        vec![Cell::text(b"=1+1"), Cell::text(b""), Cell::text(b"x\r\ny"), Cell::text(b"@SUM")],
        vec![],
    ];
    let out = encode(&rows);
    let want = "a,\"b,c\",\"say \"\"hi\"\"\",-5\r\n'=1+1,\"\",\"x\r\ny\",'@SUM\r\n\"\"\r\n";
    c.check(out == want.as_bytes().to_vec(), &format!("CSV golden: {:?}", String::from_utf8_lossy(&out)));
    for (s, w) in [("=x", "'=x"), ("+x", "'+x"), ("-x", "'-x"), ("@x", "'@x"), ("\tx", "'\tx"), ("\rx", "'\rx"), ("x=", "x="), ("", "")] {
        c.check(neutralise(s.as_bytes()) == w.as_bytes().to_vec(), &format!("neutralise {:?}", s));
    }
    let errs: [(&str, fn(CsvError) -> bool); 4] = [
        ("a\"b", |e| matches!(e, CsvError::QuoteInField(1))),
        ("\"a\"b", |e| matches!(e, CsvError::AfterQuote(3))),
        ("a\rb", |e| matches!(e, CsvError::BareCr(2))),
        ("\"ab", |e| matches!(e, CsvError::Unterminated(3))),
    ];
    for (input, want) in errs.iter() {
        c.check(matches!(parse_csv(input.as_bytes()), Err(e) if want(e)), &format!("CSV error for {:?}", input));
    }
    c.check(matches!(parse_csv(b"a,b\nc"), Ok(r) if r == vec![vec![b"a".to_vec(), b"b".to_vec()], vec![b"c".to_vec()]]), "bare LF and no final line end");
    c.check(matches!(parse_csv(b"a,\r\n"), Ok(r) if r == vec![vec![b"a".to_vec(), Vec::new()]]), "trailing empty field");
    c.check(matches!(parse_csv(b""), Ok(r) if r.is_empty()), "empty input");
    // Round trip on random cells.
    let alphabet: &[u8] = b"ab,\"\r\n=+-@\t 'x\xc3\xa9";
    let mut rng = Rng(0xC5F);
    for _ in 0..20000 {
        let nrec = 1 + rng.below(4) as usize;
        let mut recs: Vec<Vec<Cell>> = Vec::new();
        let mut want: Vec<Vec<Vec<u8>>> = Vec::new();
        for _ in 0..nrec {
            let ncell = 1 + rng.below(4) as usize;
            let mut cells = Vec::new();
            let mut wc = Vec::new();
            for _ in 0..ncell {
                if rng.below(5) == 0 {
                    let v = (rng.next() as i64) >> rng.below(64);
                    cells.push(Cell::int(v));
                    wc.push(v.to_string().into_bytes());
                } else {
                    let len = rng.below(6) as usize;
                    let bytes: Vec<u8> = (0..len).map(|_| alphabet[rng.below(alphabet.len() as u64) as usize]).collect();
                    wc.push(neutralise(&bytes));
                    cells.push(Cell::text(&bytes));
                }
            }
            recs.push(cells);
            want.push(wc);
        }
        let bytes = encode(&recs);
        c.check(matches!(parse_csv(&bytes), Ok(r) if r == want), "CSV round trip");
    }
    // Totality on random bytes: every input gives records or an error.
    let noise: &[u8] = b"a,\"\r\n";
    let mut parsed = 0;
    for _ in 0..20000 {
        let len = rng.below(12) as usize;
        let bytes: Vec<u8> = (0..len).map(|_| noise[rng.below(noise.len() as u64) as usize]).collect();
        if parse_csv(&bytes).is_ok() {
            parsed += 1;
        }
    }
    c.check(parsed > 0, "random bytes parse sometimes");
}

// ---- HTML and describe ----------------------------------------------------------------------------

fn view_checks(c: &mut Checks, schema: &Schema, decl: &ListDecl, key: &Hmac) {
    let def = Arc::clone(schema.entity(0).unwrap());
    let row = db_schema::row_check(
        &def,
        3,
        vec![
            Value::Int(1),
            Value::Text("<script>x</script>".into()),
            Value::Text("todo".into()),
            Value::Int(4),
            Value::Null,
            Value::Int(1),
            Value::Text("n".into()),
        ],
    );
    let row: Row = match row {
        Ok(r) => r,
        Err(_) => panic!("row"),
    };
    let q = parse_text(decl, "state=todo&sort=-title").ok().unwrap();
    let next = cascabel_lists::next_query(key, decl, &q, &row);
    let page = cascabel_lists_web::ListPage { rows: vec![row], next, lookups: Vec::new() };
    let base = || PathBuilder::from_static(b"/cards").unwrap();
    let html = table(decl, &q, &page, &base);
    let s = String::from_utf8_lossy(html.as_bytes()).to_string();
    c.check(s.contains("&lt;script&gt;x&lt;/script&gt;") && !s.contains("<script>"), "cell text escaped");
    c.check(s.contains("href=\"/cards?state=todo&amp;sort=title\""), &format!("sort link flips the direction: {}", s));
    c.check(s.contains("rel=\"next\"") && s.contains("after="), "pager has a next link");
    c.check(!s.contains(">account<"), "tenant column hidden");
    let link = href(decl, &q, base());
    c.check(link.as_bytes() == b"/cards?state=todo&sort=-title", "href prints the query");
    let md = describe_markdown(decl);
    c.check(md.contains("| due | int 0..100000 | yes | yes | yes |  | due due.min due.max |"), &format!("describe markdown row: {}", md));
    c.check(md.contains("`account = <tenant account>`"), "describe names the tenant");
    let json = describe_json(decl);
    match cascabel_json::decode(&json) {
        Ok(_) => c.check(true, "describe JSON decodes"),
        Err(_) => c.check(false, "describe JSON decodes"),
    }
    let js = String::from_utf8_lossy(&json).to_string();
    c.check(js.starts_with("{\"list\":\"cards\",\"entity\":\"card\",\"fields\":[{\"name\":\"account\"") && js.contains("\"tenant\":\"account\""), &format!("describe JSON: {}", js));
    let e = WebError::Query(vec![cascabel_lists::QueryIssue { code: QueryCode::UnknownParam, key: "zz".into() }]);
    c.check(e.to_json() == b"{\"code\":\"lists.query_invalid\",\"issues\":[{\"code\":\"lists.query.unknown_param\",\"key\":\"zz\"}]}".to_vec(), "error JSON");
    c.check(e.status() == 400, "query errors are 400");
    // A database error's text goes to the log only: the body is the code alone (regression:
    // `to_json` used to carry `"detail": describe(e)`, naming tables, files and values).
    let secret = "/var/lib/app.db: no such column api_token\r\nforged";
    let e = WebError::Db(DbError::Io(secret.to_string()));
    let body = String::from_utf8_lossy(&e.to_json()).to_string();
    c.check(e.to_json() == b"{\"code\":\"lists.db\"}".to_vec() && !body.contains("api_token") && !body.contains("detail"), &format!("a database error's JSON is its code only: {}", body));
    c.check(e.status() == 500, "a database error is 500");
    let r = cascabel_lists_web::error_response(&e);
    let rb = String::from_utf8_lossy(&r.body).to_string();
    c.check(r.status == 500 && !rb.contains("api_token") && !rb.contains("/var/lib"), &format!("error_response carries no database text: {}", rb));
    let line = cascabel_lists_web::log_line(&e).unwrap_or_default();
    c.check(line.contains("lists.db") && line.contains("api_token") && !line.contains('\n') && !line.contains('\r'), &format!("the log line has the detail, control bytes replaced: {}", line));
    let h = e.to_http();
    c.check(h.is_internal() && h.client_text().is_empty() && h.status() == 500, "to_http: an internal error, no client text");
    c.check(cascabel_lists_web::log_line(&WebError::NotExported).is_none(), "no log detail for a client error");
    let _ = Kind::Bool;
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    let schema = card_schema();
    let decl = cards_decl(&schema);
    let key = Hmac::new(b"a list cursor key for the self-check");
    decl_checks(&mut c, &schema);
    codec_checks(&mut c, &decl);
    statement_checks(&mut c, &schema, &decl, &key);
    csv_checks(&mut c);
    view_checks(&mut c, &schema, &decl, &key);
    let n: usize = match std::env::args().nth(1) {
        Some(a) => a.parse().unwrap_or(3000),
        None => 3000,
    };
    paging_suite(&mut c, db_sqlite::MemBackend::new(), "memory", n);
    sqlite_suite(&mut c, n);
    if c.failed == 0 {
        println!("lists check: {} checks, 0 failed", c.passed);
    } else {
        println!("lists check: {} checks, {} failed", c.passed + c.failed, c.failed);
        std::process::exit(1);
    }
}

#[cfg(feature = "sqlite")]
fn sqlite_suite(c: &mut Checks, n: usize) {
    let dir = std::env::var("LISTS_SCRATCH").unwrap_or_else(|_| ".".to_string());
    let path = format!("{}/lists_check.db", dir);
    let _ = std::fs::remove_file(&path);
    paging_suite(c, db_sqlite::SqliteBackend::file(&path), "sqlite", n);
}

#[cfg(not(feature = "sqlite"))]
fn sqlite_suite(_c: &mut Checks, _n: usize) {
    println!("sqlite: not built (build with --feature lists_check/sqlite)");
}
