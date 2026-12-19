//! Self-check of declared formats, joined columns and aggregate lists (GAP-20, GAP-24).
//! Rust dialect; run as `lists_columns_check [ENTRIES]`.
//!
//! - formats: fixed cases for every `Format`, date buckets, and every format on random values
//!   (total: no panic; an Int always gives text);
//! - declarations: every new `DeclCode` is produced by a bad declaration;
//! - lookup statements: tenant comparison first, refusals, no caller text in SQL;
//! - against the in-memory backend (and SQLite with `--feature lists_columns_check/sqlite`),
//!   two accounts, a cross-account Ref planted directly in the store: every joined cell of every
//!   page equals the brute-force answer (a row of another account is never shown), every
//!   statement the shell issues for a scoped entity carries the caller's tenant comparison
//!   first, and the CSV shows the same cells;
//! - aggregates: for several queries and page sizes, the pages of groups joined equal a
//!   brute-force grouping, totals equal the sums of the groups and the row list's own count,
//!   the CSV parses back to the same groups and totals, overflow and row bounds refuse, and
//!   the aggregate codec round-trips.

use std::sync::Arc;

use cascabel_authz::{authorize, issue_session, open_session, own_collection, Hmac, Policy, Rule, Subject, Tenant};
use cascabel_core::PathBuilder;
use cascabel_lists::{
    aggregate, bucket_start, format_value, list, lookup_statement, parse, parse_agg, parse_csv, print_agg, AggDecl,
    AggQuery, Bucket, Cell, DeclCode, DurationUnit, Epoch, Format, ListDecl, ListError, ListQuery, QueryCode,
};
use cascabel_lists_web::agg::{describe_agg_json, describe_agg_markdown, export_agg_csv, fetch_aggregate, agg_table};
use cascabel_lists_web::{describe_json, describe_markdown, export_csv, fetch, table, WebError};
use db_query::{render, store, Backend, Col, Connection, DbError, Filter, MigratePolicy, OpenMode, Select, Statement};
use db_schema::{Changeset, CmpOp, EntityDef, FieldDef, FieldType, OnDelete, Row, Schema, Value};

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

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(2685821657736338717)
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
}

// ---- schema: client <- project <- entry, all scoped by account; tag is unscoped ----------------

const CLIENT: usize = 0;
const PROJECT: usize = 1;
const ENTRY: usize = 2;
const TAG: usize = 3;
// client fields
const C_ACCOUNT: usize = 0;
const C_NAME: usize = 1;
const C_SECRET: usize = 2;
// project fields
const P_ACCOUNT: usize = 0;
const P_NAME: usize = 1;
const P_CLIENT: usize = 2;
const P_RATE: usize = 3;
const P_STATUS: usize = 4;
const P_TAG: usize = 5;
// entry fields
const E_ACCOUNT: usize = 0;
const E_PROJECT: usize = 1;
const E_PERSON: usize = 2;
const E_DAY: usize = 3;
const E_MINUTES: usize = 4;
const E_BIG: usize = 5;

fn field(name: &str, ty: FieldType, nullable: bool) -> FieldDef {
    FieldDef { name: name.to_string(), ty, nullable, default: None }
}

fn reference(entity: &str) -> FieldType {
    FieldType::Ref { entity: entity.to_string(), on_delete: OnDelete::Restrict }
}

fn entity(name: &str, fields: Vec<FieldDef>) -> EntityDef {
    EntityDef { name: name.to_string(), fields, uniques: Vec::new(), checks: Vec::new() }
}

fn schema() -> Schema {
    let account = || field("account", FieldType::Int { min: 1, max: 1_000_000 }, false);
    let s = Schema::new(vec![
        entity("client", vec![account(), field("name", FieldType::Text { min_len: 1, max_len: 80 }, false), field("secret", FieldType::Text { min_len: 0, max_len: 80 }, false)]),
        entity(
            "project",
            vec![
                account(),
                field("name", FieldType::Text { min_len: 1, max_len: 80 }, false),
                field("client", reference("client"), false),
                field("hourly_rate_minor", FieldType::Int { min: -1_000_000_000, max: 1_000_000_000 }, false),
                field("status", FieldType::Enum { names: vec!["active".into(), "archived".into()] }, false),
                field("tag", reference("tag"), true),
            ],
        ),
        entity(
            "entry",
            vec![
                account(),
                field("project", reference("project"), false),
                field("person", FieldType::Text { min_len: 1, max_len: 40 }, false),
                field("spent_day", FieldType::Int { min: 0, max: 40_000 }, false),
                field("minutes", FieldType::Int { min: 0, max: 1440 }, true),
                field("big", FieldType::Int { min: -i64::MAX, max: i64::MAX }, false),
            ],
        ),
        entity("tag", vec![field("label", FieldType::Text { min_len: 1, max_len: 40 }, false)]),
    ]);
    match s {
        Ok(s) => s,
        Err(_) => panic!("schema"),
    }
}

fn ok<T>(r: Result<T, Vec<cascabel_lists::DeclIssue>>, what: &str) -> T {
    match r {
        Ok(d) => d,
        Err(e) => panic!("{} refused: {}", what, e.iter().map(|i| i.code.code()).collect::<Vec<_>>().join(" ")),
    }
}

fn clients(s: &Schema) -> ListDecl {
    ok(list("clients", CLIENT).tenant(C_ACCOUNT).hide(C_SECRET).sort(C_NAME).csv().finish(s), "clients")
}

fn tags(s: &Schema) -> ListDecl {
    ok(list("tags", TAG).finish(s), "tags")
}

fn projects(s: &Schema) -> ListDecl {
    let c = clients(s);
    ok(
        list("projects", PROJECT)
            .tenant(P_ACCOUNT)
            .columns(&[P_NAME, P_RATE, P_STATUS])
            .filter(P_CLIENT)
            .sort(P_NAME)
            .money(P_RATE, "USD")
            .labels(P_STATUS, &["Active", "<b>Archived</b>"])
            .join("client_name", P_CLIENT, &c, C_NAME)
            .page_size(5, 50)
            .csv()
            .finish(s),
        "projects",
    )
}

fn entries(s: &Schema) -> ListDecl {
    let p = projects(s);
    ok(
        list("entries", ENTRY)
            .tenant(E_ACCOUNT)
            .columns(&[E_PERSON, E_DAY, E_MINUTES, E_BIG])
            .filter(E_PROJECT)
            .filter(E_DAY)
            .filter(E_PERSON)
            .sort(E_DAY)
            .date(E_DAY, Epoch::Unix)
            .duration(E_MINUTES, DurationUnit::Minutes)
            .join("project_name", E_PROJECT, &p, P_NAME)
            .page_size(10, 100)
            .csv()
            .finish(s),
        "entries",
    )
}

fn by_project(s: &Schema) -> AggDecl {
    let e = entries(s);
    ok(aggregate("hours_by_project").group(E_PROJECT).sum(E_MINUTES).page_size(3, 50).csv().finish(&e), "by_project")
}

fn by_week(s: &Schema) -> AggDecl {
    let e = entries(s);
    ok(aggregate("hours_by_week").group_by(E_DAY, Bucket::Week).group(E_PERSON).sum(E_MINUTES).csv().finish(&e), "by_week")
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
        None => panic!("tenant"),
    }
}

fn pairs(text: &str) -> Vec<(String, String)> {
    text.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (k.to_string(), v.to_string()),
            None => (p.to_string(), String::new()),
        })
        .collect()
}

fn codes(r: Result<impl Sized, Vec<cascabel_lists::DeclIssue>>) -> Vec<DeclCode> {
    match r {
        Ok(_) => Vec::new(),
        Err(e) => e.iter().map(|i| i.code).collect(),
    }
}

// ---- formats -------------------------------------------------------------------------------

/// `v / 10^scale` written out with i128 arithmetic: the expected text of a money or fixed cell.
fn decimal_oracle(v: i64, scale: u32) -> String {
    let mag = (v as i128).unsigned_abs();
    let p = 10u128.pow(scale);
    let sign = if v < 0 { "-" } else { "" };
    if scale == 0 {
        format!("{}{}", sign, mag)
    } else {
        format!("{}{}.{:0width$}", sign, mag / p, mag % p, width = scale as usize)
    }
}

fn format_checks(c: &mut Checks) {
    let usd = Format::Money { currency: cascabel_money::currency(b"USD").ok().unwrap() };
    let jpy = Format::Money { currency: cascabel_money::currency(b"JPY").ok().unwrap() };
    let cases: Vec<(Format, Value, &str)> = vec![
        (usd.clone(), Value::Int(15000), "150.00 USD"),
        (usd.clone(), Value::Int(-5), "-0.05 USD"),
        (usd.clone(), Value::Int(0), "0.00 USD"),
        (usd.clone(), Value::Int(i64::MAX), "92233720368547758.07 USD"),
        (usd.clone(), Value::Int(i64::MIN), "-92233720368547758.08 USD"),
        (usd.clone(), Value::Int(999_999_999_999_999_999), "9999999999999999.99 USD"),
        (usd.clone(), Value::Int(1_000_000_000_000_000_000), "10000000000000000.00 USD"),
        (Format::Fixed { scale: 18 }, Value::Int(i64::MAX), "9.223372036854775807"),
        (Format::Fixed { scale: 18 }, Value::Int(1_000_000_000_000_000_000), "1.000000000000000000"),
        (Format::Fixed { scale: 18 }, Value::Int(-1), "-0.000000000000000001"),
        (Format::Fixed { scale: 1 }, Value::Int(i64::MIN), "-922337203685477580.8"),
        (usd.clone(), Value::Null, ""),
        (usd.clone(), Value::Text("x".into()), "x"),
        (jpy, Value::Int(1500), "1500 JPY"),
        (Format::Fixed { scale: 4 }, Value::Int(15000), "1.5000"),
        (Format::Fixed { scale: 2 }, Value::Int(-1), "-0.01"),
        (Format::Date { epoch: Epoch::Unix }, Value::Int(0), "1970-01-01"),
        (Format::Date { epoch: Epoch::Unix }, Value::Int(19723), "2024-01-01"),
        (Format::Date { epoch: Epoch::Unix }, Value::Int(-719162), "0001-01-01"),
        (Format::Date { epoch: Epoch::Unix }, Value::Int(-719163), "-719163"),
        (Format::Date { epoch: Epoch::Civil }, Value::Int(0), "0001-01-01"),
        (Format::Date { epoch: Epoch::Civil }, Value::Int(3652058), "9999-12-31"),
        (Format::Date { epoch: Epoch::Civil }, Value::Int(3652059), "3652059"),
        (Format::Duration { unit: DurationUnit::Minutes }, Value::Int(90), "1:30"),
        (Format::Duration { unit: DurationUnit::Minutes }, Value::Int(-5), "-0:05"),
        (Format::Duration { unit: DurationUnit::Seconds }, Value::Int(3725), "1:02:05"),
        (Format::Duration { unit: DurationUnit::Minutes }, Value::Int(i64::MIN), "-153722867280912930:08"),
        (Format::Label { pairs: vec![("a".into(), "Alpha".into())] }, Value::Text("a".into()), "Alpha"),
        (Format::Label { pairs: vec![("a".into(), "Alpha".into())] }, Value::Text("b".into()), "b"),
    ];
    for (f, v, want) in cases.iter() {
        let got = format_value(f, v);
        c.check(got == *want, &format!("format {:?} -> {:?}, want {:?}", cascabel_lists::format_name(f), got, want));
    }
    // Buckets: 2024-01-03 (a Wednesday) is in the week of Monday 2024-01-01; 2024-02-15 in 2024-02.
    c.check(bucket_start(Epoch::Unix, Bucket::Week, 19725) == 19723, "week bucket starts on Monday");
    c.check(bucket_start(Epoch::Unix, Bucket::Week, 19723) == 19723, "a Monday is its own week");
    c.check(bucket_start(Epoch::Unix, Bucket::Month, 19768) == 19754, "month bucket starts on the 1st");
    c.check(bucket_start(Epoch::Unix, Bucket::Day, 19768) == 19768, "day bucket is the day");
    c.check(bucket_start(Epoch::Civil, Bucket::Week, -3) == -3, "a non-date is its own bucket");
    c.check(cascabel_lists::bucket_text(Epoch::Unix, Bucket::Month, &Value::Int(19768)) == "2024-02", "month text");
    // Random values: total, and every Int gives non-empty text; weeks always start on a Monday.
    let mut rng = Rng(0xF0F0);
    let fmts = [
        usd,
        Format::Fixed { scale: 18 },
        Format::Date { epoch: Epoch::Unix },
        Format::Date { epoch: Epoch::Civil },
        Format::Duration { unit: DurationUnit::Seconds },
        Format::Duration { unit: DurationUnit::Minutes },
    ];
    let mut n = 0u64;
    for i in 0..20_000u64 {
        let v = match i % 4 {
            0 => rng.next() as i64,
            1 => rng.below(4_000_000) as i64 - 800_000,
            2 => rng.below(200) as i64 - 100,
            _ => [i64::MIN, i64::MAX, 0, -1][rng.below(4) as usize],
        };
        for f in fmts.iter() {
            let t = format_value(f, &Value::Int(v));
            if t.is_empty() {
                c.check(false, &format!("{} of {} is empty", cascabel_lists::format_name(f), v));
            }
            // Money and fixed text is exact for every i64 (19 digits included), never raw units.
            let want = match f {
                Format::Money { .. } => Some(format!("{} USD", decimal_oracle(v, 2))),
                Format::Fixed { scale } => Some(decimal_oracle(v, *scale as u32)),
                _ => None,
            };
            if let Some(w) = want {
                if t != w {
                    c.check(false, &format!("{} of {}: {:?}, want {:?}", cascabel_lists::format_name(f), v, t, w));
                }
            }
            n += 1;
        }
        for scale in [0u8, 1, 2, 9, 17, 18] {
            let w = cascabel_lists::wide_text(v, scale);
            if w.as_deref() != Some(decimal_oracle(v, scale as u32).as_str()) {
                c.check(false, &format!("wide_text({}, {}) = {:?}", v, scale, w));
            }
        }
        let w = bucket_start(Epoch::Unix, Bucket::Week, v);
        if let Some(d) = cascabel_lists::civil_day(Epoch::Unix, v) {
            let wd = cascabel_lists::civil_day(Epoch::Unix, w).map(|x| x.weekday_index());
            c.check(wd == Some(0) && w <= v && v - w < 7 && d.day_number() as i64 - 719162 == v, "week bucket of a date");
        } else {
            c.check(w == v, "week bucket of a non-date");
        }
    }
    c.check(true, &format!("{} random formats", n));
}

// ---- declarations --------------------------------------------------------------------------

fn decl_checks(c: &mut Checks, s: &Schema) {
    let cl = clients(s);
    let tg = tags(s);
    let base = || list("projects", PROJECT).tenant(P_ACCOUNT);
    let has = |cs: &Vec<DeclCode>, code: DeclCode| cs.contains(&code);
    c.check(has(&codes(base().join("id", P_CLIENT, &cl, C_NAME).finish(s)), DeclCode::JoinName), "join named id");
    c.check(has(&codes(base().join("name", P_CLIENT, &cl, C_NAME).finish(s)), DeclCode::JoinName), "join named as a field");
    c.check(has(&codes(base().join("cn", P_CLIENT, &cl, C_NAME).join("cn", P_CLIENT, &cl, C_NAME).finish(s)), DeclCode::JoinName), "join named twice");
    c.check(has(&codes(base().join("Bad Name", P_CLIENT, &cl, C_NAME).finish(s)), DeclCode::JoinName), "join name not an identifier");
    c.check(has(&codes(base().join("cn", P_NAME, &cl, C_NAME).finish(s)), DeclCode::JoinTarget), "join through a Text field");
    c.check(has(&codes(base().join("cn", P_TAG, &cl, C_NAME).finish(s)), DeclCode::JoinTarget), "join through a Ref to another entity");
    c.check(has(&codes(base().join("tl", P_TAG, &tg, 0).finish(s)), DeclCode::JoinTenant), "scoped list joins an unscoped list");
    let open_projects = list("open_projects", PROJECT).join("cn", P_CLIENT, &cl, C_NAME).finish(s);
    c.check(has(&codes(open_projects), DeclCode::JoinTenant), "unscoped list joins a scoped list");
    c.check(has(&codes(base().join("cs", P_CLIENT, &cl, C_SECRET).finish(s)), DeclCode::JoinNotShown), "join shows a hidden field");
    c.check(has(&codes(base().join("ca", P_CLIENT, &cl, C_ACCOUNT).finish(s)), DeclCode::JoinNotShown), "join shows the tenant column");
    c.check(has(&codes(base().join("cx", P_CLIENT, &cl, 99).finish(s)), DeclCode::JoinNotShown), "join shows no field");
    c.check(has(&codes(base().join("cn", 99, &cl, C_NAME).finish(s)), DeclCode::UnknownField), "join through no field");
    c.check(has(&codes(base().hide(P_CLIENT).join("cn", P_CLIENT, &cl, C_NAME).finish(s)), DeclCode::HiddenExposed), "join through a hidden Ref");
    let mut many = base();
    for i in 0..9 {
        many = many.join(&format!("c{}", i), P_CLIENT, &cl, C_NAME);
    }
    c.check(has(&codes(many.finish(s)), DeclCode::TooManyJoins), "too many joins");
    // A join through a list over another schema's entity index.
    let other = ok(list("others", 0).tenant(C_ACCOUNT).finish(s), "others");
    c.check(has(&codes(list("e", ENTRY).tenant(E_ACCOUNT).join("pn", E_PROJECT, &other, C_NAME).finish(s)), DeclCode::JoinTarget), "join through a list of another entity");
    // Formats.
    c.check(has(&codes(base().money(P_NAME, "USD").finish(s)), DeclCode::FormatKind), "money on Text");
    c.check(has(&codes(base().money(P_RATE, "XYZ").finish(s)), DeclCode::UnknownCurrency), "unknown currency");
    c.check(has(&codes(base().fixed(P_RATE, 0).finish(s)), DeclCode::FormatKind), "fixed scale 0");
    c.check(has(&codes(base().fixed(P_RATE, 19).finish(s)), DeclCode::FormatKind), "fixed scale 19");
    c.check(has(&codes(base().money(P_RATE, "USD").fixed(P_RATE, 2).finish(s)), DeclCode::FormatKind), "two formats on a field");
    c.check(has(&codes(base().labels(P_STATUS, &["One"]).finish(s)), DeclCode::FormatKind), "labels count differs");
    c.check(has(&codes(base().labels(P_STATUS, &["One", ""]).finish(s)), DeclCode::FormatKind), "empty label");
    c.check(has(&codes(base().labels(P_STATUS, &["One", "Two\n| forged | row |"]).finish(s)), DeclCode::FormatKind), "label with a newline");
    c.check(has(&codes(base().labels(P_STATUS, &["One\t", "Two"]).finish(s)), DeclCode::FormatKind), "label with a tab");
    c.check(has(&codes(base().labels(P_STATUS, &["One\u{7f}", "Two"]).finish(s)), DeclCode::FormatKind), "label with DEL");
    c.check(codes(base().labels(P_STATUS, &["A | b", "B \\ c"]).finish(s)).is_empty(), "a label with a bar is accepted (the review table escapes it)");
    c.check(has(&codes(base().labels(P_RATE, &["One", "Two"]).finish(s)), DeclCode::FormatKind), "labels on an Int");
    c.check(has(&codes(base().date(P_NAME, Epoch::Unix).finish(s)), DeclCode::FormatKind), "date on Text");
    c.check(has(&codes(base().duration(P_STATUS, DurationUnit::Minutes).finish(s)), DeclCode::FormatKind), "duration on Enum");
    c.check(has(&codes(base().money(P_ACCOUNT, "USD").finish(s)), DeclCode::TenantExposed), "format on the tenant column");
    c.check(has(&codes(base().hide(P_RATE).money(P_RATE, "USD").finish(s)), DeclCode::HiddenExposed), "format on a hidden field");
    c.check(has(&codes(base().money(99, "USD").finish(s)), DeclCode::UnknownField), "format on no field");
    c.check(codes(list("only_joins", PROJECT).tenant(P_ACCOUNT).columns(&[]).join("cn", P_CLIENT, &cl, C_NAME).finish(s)).is_empty(), "a list of joined columns only is accepted");
    // Aggregates.
    let e = entries(s);
    c.check(has(&codes(aggregate("a").finish(&e)), DeclCode::GroupCount), "no group");
    c.check(has(&codes(aggregate("a").group(E_PERSON).group(E_DAY).group(E_MINUTES).group(E_BIG).group(E_PROJECT).finish(&e)), DeclCode::GroupCount), "five groups");
    c.check(has(&codes(aggregate("a").group(E_PERSON).group(E_PERSON).finish(&e)), DeclCode::Duplicate), "group twice");
    c.check(has(&codes(aggregate("a").group(E_ACCOUNT).finish(&e)), DeclCode::NotPermitted), "group on the tenant column");
    c.check(has(&codes(aggregate("a").group_by(E_MINUTES, Bucket::Week).finish(&e)), DeclCode::NotGroupable), "bucket without a date format");
    c.check(has(&codes(aggregate("a").group(E_PERSON).sum(E_PERSON).finish(&e)), DeclCode::NotSummable), "sum of Text");
    c.check(has(&codes(aggregate("a").group(E_PERSON).sum(E_PROJECT).finish(&e)), DeclCode::NotSummable), "sum of a Ref");
    c.check(has(&codes(aggregate("a").group(E_PERSON).sum(E_ACCOUNT).finish(&e)), DeclCode::NotPermitted), "sum of the tenant column");
    c.check(has(&codes(aggregate("a").group(E_PERSON).sum(E_MINUTES).sum(E_MINUTES).finish(&e)), DeclCode::Duplicate), "sum twice");
    c.check(has(&codes(aggregate("a").group(E_PERSON).sum(99).finish(&e)), DeclCode::UnknownField), "sum of no field");
    c.check(has(&codes(aggregate("A b").group(E_PERSON).finish(&e)), DeclCode::BadName), "aggregate name");
    c.check(has(&codes(aggregate("a").group(E_PERSON).page_size(0, 10).finish(&e)), DeclCode::PageBounds), "aggregate page size 0");
    c.check(has(&codes(aggregate("a").group(E_PERSON).page_size(10, 501).finish(&e)), DeclCode::PageBounds), "aggregate page size 501");
    let mut sums = aggregate("a").group(E_PERSON);
    for _ in 0..9 {
        sums = sums.sum(E_MINUTES);
    }
    c.check(has(&codes(sums.finish(&e)), DeclCode::NotSummable), "too many sums");
    // A Ref not shown as a column but shown through a join may be grouped.
    c.check(codes(aggregate("a").group(E_PROJECT).finish(&e)).is_empty(), "group on a joined Ref");
    let plain = ok(list("plain", ENTRY).tenant(E_ACCOUNT).columns(&[E_PERSON]).finish(s), "plain");
    c.check(has(&codes(aggregate("a").group(E_PROJECT).finish(&plain)), DeclCode::NotPermitted), "group on a Ref neither shown nor joined");
    c.check(has(&codes(aggregate("a").group(E_PERSON).sum(E_MINUTES).finish(&plain)), DeclCode::NotPermitted), "sum of a field not shown");
    for code in [
        DeclCode::JoinName, DeclCode::JoinTarget, DeclCode::JoinTenant, DeclCode::JoinNotShown, DeclCode::TooManyJoins,
        DeclCode::FormatKind, DeclCode::UnknownCurrency, DeclCode::GroupCount, DeclCode::NotGroupable,
        DeclCode::NotSummable, DeclCode::NotPermitted,
    ] {
        c.check(code.code().starts_with("lists.decl."), "code prefix");
    }
}

// ---- lookup statements ---------------------------------------------------------------------

fn lookup_checks(c: &mut Checks, s: &Schema, key: &Hmac) {
    let p = projects(s);
    let join = &p.joins()[0];
    let t7 = tenant_of(key, 7);
    match lookup_statement(join, &[3, 5], Some(&t7)) {
        Ok(st) => {
            let first = match &st.filter {
                Filter::And(parts) => {
                    matches!(parts.first(), Some(Filter::Cmp { col: Col::Field(C_ACCOUNT), op: CmpOp::Eq, value: Value::Int(7) }))
                        && matches!(parts.get(1), Some(Filter::In { col: Col::Id, values }) if values.len() == 2)
                        && parts.len() == 2
                }
                _ => false,
            };
            c.check(first && st.entity == CLIENT, "lookup: tenant comparison first, then id IN");
            match render(s, &Statement::Select(st)) {
                Ok(r) => c.check(r.params.len() >= 3 && !r.sql.contains('7'), &format!("lookup renders with bound parameters: {} {:?}", r.sql, r.params.len())),
                Err(e) => c.check(false, &format!("lookup render: {}", db_query::describe(&e))),
            }
        }
        Err(e) => c.check(false, &format!("lookup refused: {}", e.code())),
    }
    c.check(matches!(lookup_statement(join, &[3], None), Err(ListError::TenantRequired)), "lookup without a tenant");
    c.check(matches!(lookup_statement(join, &[], Some(&t7)), Err(ListError::BadLookup)), "lookup of no ids");
    let ids: Vec<i64> = (1..=501).collect();
    c.check(matches!(lookup_statement(join, &ids, Some(&t7)), Err(ListError::BadLookup)), "lookup of 501 ids");
    c.check(lookup_statement(join, &ids[..500], Some(&t7)).is_ok(), "lookup of 500 ids");
    let open = ok(list("open_projects", PROJECT).columns(&[P_NAME]).join("tl", P_TAG, &tags(s), 0).finish(s), "open");
    c.check(matches!(lookup_statement(&open.joins()[0], &[1], Some(&t7)), Err(ListError::TenantUnsupported)), "tenant on an unscoped lookup");
    c.check(lookup_statement(&open.joins()[0], &[1], None).is_ok(), "unscoped lookup");
    let too_big = tenant_of(key, u64::MAX);
    c.check(matches!(lookup_statement(join, &[1], Some(&too_big)), Err(ListError::TenantOutOfRange)), "lookup tenant out of range");
    c.check(cascabel_lists::lookup_ids(&[], P_CLIENT).is_empty(), "no rows, no ids");
}

// ---- the data -----------------------------------------------------------------------------

struct Data {
    clients: Vec<(i64, i64, String)>,        // id, account, name
    projects: Vec<(i64, i64, String, i64, i64)>, // id, account, name, client id, rate
    entries: Vec<(i64, i64, i64, String, i64, Option<i64>)>, // id, account, project, person, day, minutes
}

fn insert<C: Connection>(c: &mut Checks, conn: &mut C, s: &Schema, e: usize, values: Vec<Value>) -> i64 {
    let def = Arc::clone(s.entity(e).unwrap());
    let mut cs = Changeset::for_insert(&def);
    for (f, v) in values.iter().enumerate() {
        cs.put(f, v.clone());
    }
    let row = match cs.validate() {
        Ok(r) => r,
        Err(_) => {
            c.check(false, &format!("generated row of entity {} is invalid", e));
            return 0;
        }
    };
    match store::insert(conn, s, &row) {
        Ok(id) => id,
        Err(err) => {
            c.check(false, &format!("insert: {}", db_query::describe(&err)));
            0
        }
    }
}

const PEOPLE: [&str; 4] = ["ana", "bo", "=cmd()", "dee"];

fn insert_data<C: Connection>(c: &mut Checks, conn: &mut C, s: &Schema, n: usize) -> Data {
    let mut rng = Rng(0xBEEF);
    let mut d = Data { clients: Vec::new(), projects: Vec::new(), entries: Vec::new() };
    insert(c, conn, s, TAG, vec![Value::Text("t".into())]);
    for i in 0..8 {
        let account = 1 + (i % 2) as i64;
        let name = format!("<i>Client {}</i>", i);
        let id = insert(c, conn, s, CLIENT, vec![Value::Int(account), Value::Text(name.clone()), Value::Text("s3cret".into())]);
        d.clients.push((id, account, name));
    }
    for i in 0..30 {
        let account = 1 + (i % 2) as i64;
        // Every seventh project points at a client of the other account (a cross-account Ref
        // written straight to the store): the join must not show that client's name.
        let pool: Vec<&(i64, i64, String)> =
            d.clients.iter().filter(|cl| if i % 7 == 3 { cl.1 != account } else { cl.1 == account }).collect();
        let client = pool[rng.below(pool.len() as u64) as usize].0;
        let rate = rng.below(40_000) as i64 - 2_000;
        let name = format!("Project {:02}", i);
        let id = insert(
            c,
            conn,
            s,
            PROJECT,
            vec![
                Value::Int(account),
                Value::Text(name.clone()),
                Value::Int(client),
                Value::Int(rate),
                Value::Text(if i % 3 == 0 { "archived" } else { "active" }.into()),
                Value::Null,
            ],
        );
        d.projects.push((id, account, name, client, rate));
    }
    for i in 0..n {
        let account = 1 + (rng.below(2)) as i64;
        let pool: Vec<i64> =
            d.projects.iter().filter(|p| if i % 50 == 7 { p.1 != account } else { p.1 == account }).map(|p| p.0).collect();
        let project = pool[rng.below(pool.len() as u64) as usize];
        let person = PEOPLE[rng.below(4) as usize].to_string();
        let day = 19_700 + rng.below(90) as i64;
        let minutes = if i % 9 == 0 { None } else { Some(rng.below(600) as i64) };
        let id = insert(
            c,
            conn,
            s,
            ENTRY,
            vec![
                Value::Int(account),
                Value::Int(project),
                Value::Text(person.clone()),
                Value::Int(day),
                match minutes {
                    Some(m) => Value::Int(m),
                    None => Value::Null,
                },
                Value::Int(1),
            ],
        );
        d.entries.push((id, account, project, person, day, minutes));
    }
    d
}

/// Every statement for a scoped entity starts with that entity's tenant comparison = account.
fn scoped_ok(st: &Select, account: i64) -> bool {
    let tenant_field = match st.entity {
        CLIENT => C_ACCOUNT,
        PROJECT => P_ACCOUNT,
        ENTRY => E_ACCOUNT,
        _ => return true,
    };
    match &st.filter {
        Filter::And(parts) => matches!(parts.first(), Some(Filter::Cmp { col: Col::Field(f), op: CmpOp::Eq, value: Value::Int(a) }) if *f == tenant_field && *a == account),
        _ => false,
    }
}

fn backend_suite<B: Backend>(c: &mut Checks, backend: B, label: &str, n: usize) {
    let s = schema();
    let key = Hmac::new(b"a list cursor key for the columns check");
    let mut conn = match backend.connect(OpenMode::ReadWrite) {
        Ok(conn) => conn,
        Err(e) => panic!("{}: connect: {}", label, db_query::describe(&e)),
    };
    if let Err(e) = store::migrate(&mut conn, &s, MigratePolicy::Safe) {
        panic!("{}: migrate: {}", label, db_query::describe(&e));
    }
    let d = insert_data(c, &mut conn, &s, n);
    let pdecl = projects(&s);
    let edecl = entries(&s);
    let mut unscoped = 0u64;
    let mut statements = 0u64;
    let mut joined_cells = 0u64;
    let mut cross_hidden = 0u64;
    for account in [1i64, 2] {
        let tenant = tenant_of(&key, account as u64);
        let mut select = |st: &Select| -> Result<Vec<Row>, DbError> {
            statements += 1;
            if !scoped_ok(st, account) {
                unscoped += 1;
            }
            store::select(&mut conn, &s, st)
        };
        // Projects: every page's joined client name equals brute force.
        for size in [1u32, 4, 50] {
            let q = parse(&pdecl, &pairs(&format!("size={}", size))).ok().unwrap();
            let mut current = q.clone();
            let mut seen = 0usize;
            loop {
                let page = match fetch(&pdecl, &current, Some(&tenant), &key, &mut select) {
                    Ok(p) => p,
                    Err(e) => {
                        c.check(false, &format!("{}: projects fetch: {}", label, e.code()));
                        break;
                    }
                };
                for row in page.rows.iter() {
                    seen += 1;
                    let p = d.projects.iter().find(|p| p.0 == row.id()).unwrap();
                    let want = d.clients.iter().find(|cl| cl.0 == p.3 && cl.1 == account).map(|cl| cl.2.clone());
                    let got = cascabel_lists_web::joined_value(&pdecl, &page, 0, row).map(|v| cascabel_lists::plain_text(v));
                    joined_cells += 1;
                    if want.is_none() {
                        cross_hidden += 1;
                    }
                    c.check(got == want, &format!("{}: joined client of project {} (account {}): {:?} vs {:?}", label, p.0, account, got, want));
                }
                if size == 4 && current.page() == &cascabel_lists::Page::First {
                    let base = || PathBuilder::from_static(b"/projects").unwrap();
                    let html = String::from_utf8_lossy(table(&pdecl, &current, &page, &base).as_bytes()).to_string();
                    c.check(html.contains(">client_name<") && html.contains("&lt;i&gt;Client") && !html.contains("<i>"), &format!("{}: joined cells escaped", label));
                    c.check(html.contains(" USD<"), "money shown with its currency");
                    c.check(!html.contains("<b>"), "labels escaped");
                    c.check(!html.contains(">hourly_rate_minor<") || html.contains(" USD"), "rate formatted");
                }
                match page.next {
                    Some(nq) => current = nq,
                    None => break,
                }
            }
            let want = d.projects.iter().filter(|p| p.1 == account).count();
            c.check(seen == want, &format!("{}: every project of account {} listed", label, account));
        }
        // Entries: the joined project name and the formatted day; the CSV shows the same.
        let q = parse(&edecl, &pairs("size=100")).ok().unwrap();
        match export_csv(&edecl, &q, Some(&tenant), &key, 100_000, &mut select) {
            Ok(bytes) => {
                let rows = parse_csv(&bytes).ok().unwrap_or_default();
                let mine: Vec<_> = d.entries.iter().filter(|e| e.1 == account).collect();
                c.check(rows.len() == mine.len() + 1, &format!("{}: CSV has every entry of account {}", label, account));
                c.check(rows.first().map(|h| h.iter().map(|x| String::from_utf8_lossy(x).to_string()).collect::<Vec<_>>())
                    == Some(vec!["id".into(), "person".into(), "spent_day".into(), "minutes".into(), "big".into(), "project_name".into()]), "CSV header has the joined column");
                for r in rows.iter().skip(1) {
                    let id: i64 = String::from_utf8_lossy(&r[0]).parse().unwrap_or(-1);
                    let e = match d.entries.iter().find(|e| e.0 == id) {
                        Some(e) => e,
                        None => {
                            c.check(false, "CSV row of an unknown entry");
                            continue;
                        }
                    };
                    let pname = d.projects.iter().find(|p| p.0 == e.2 && p.1 == account).map(|p| p.2.clone()).unwrap_or_default();
                    let day = format_value(&Format::Date { epoch: Epoch::Unix }, &Value::Int(e.4));
                    let minutes = e.5.map(|m| format!("{}:{:02}", m / 60, m % 60)).unwrap_or_default();
                    let person = if e.3.starts_with('=') { format!("'{}", e.3) } else { e.3.clone() };
                    let got: Vec<String> = r.iter().map(|x| String::from_utf8_lossy(x).to_string()).collect();
                    c.check(got[1..] == [person, day, minutes, "1".to_string(), pname], &format!("{}: CSV row {:?}", label, got));
                }
            }
            Err(e) => c.check(false, &format!("{}: entries CSV: {}", label, e.code())),
        }
        // Aggregates.
        agg_suite(c, &s, &d, account, &tenant, &key, &mut select, label);
    }
    c.check(unscoped == 0, &format!("{}: {} of {} statements lacked the caller's tenant comparison first", label, unscoped, statements));
    c.check(cross_hidden > 0, "the cross-account references were exercised");
    println!(
        "{}: {} statements, all tenant-first; {} joined cells compared with brute force ({} cross-account references shown empty)",
        label, statements, joined_cells, cross_hidden
    );
}

fn want_groups(d: &Data, account: i64, filter: &dyn Fn(&(i64, i64, i64, String, i64, Option<i64>)) -> bool, key: &dyn Fn(&(i64, i64, i64, String, i64, Option<i64>)) -> Vec<Value>) -> Vec<(Vec<Value>, i64, u64)> {
    let mut out: Vec<(Vec<Value>, i64, u64)> = Vec::new();
    for e in d.entries.iter().filter(|e| e.1 == account && filter(e)) {
        let k = key(e);
        match out.iter_mut().find(|g| cascabel_lists::key_cmp(&g.0, &k) == 0) {
            Some(g) => {
                g.1 += e.5.unwrap_or(0);
                g.2 += 1;
            }
            None => out.push((k, e.5.unwrap_or(0), 1)),
        }
    }
    out.sort_by(|a, b| cascabel_lists::key_cmp(&a.0, &b.0).cmp(&0));
    out
}

#[allow(clippy::too_many_arguments)]
fn agg_suite<F>(c: &mut Checks, s: &Schema, d: &Data, account: i64, tenant: &Tenant, key: &Hmac, select: &mut F, label: &str)
where
    F: FnMut(&Select) -> Result<Vec<Row>, DbError>,
{
    let bp = by_project(s);
    let bw = by_week(s);
    let edecl = entries(s);
    let p0 = d.projects.iter().find(|p| p.1 == account).unwrap().0;
    let queries: Vec<(String, Box<dyn Fn(&(i64, i64, i64, String, i64, Option<i64>)) -> bool>)> = vec![
        (String::new(), Box::new(|_| true)),
        ("spent_day.min=19720&spent_day.max=19750".into(), Box::new(|e| e.4 >= 19720 && e.4 <= 19750)),
        (format!("project={}", p0), Box::new(move |e| e.2 == p0)),
        ("person=ana&person=bo".into(), Box::new(|e| e.3 == "ana" || e.3 == "bo")),
    ];
    for (qt, filter) in queries.iter() {
        for (decl, keyf) in [
            (&bp, Box::new(|e: &(i64, i64, i64, String, i64, Option<i64>)| vec![Value::Int(e.2)]) as Box<dyn Fn(&(i64, i64, i64, String, i64, Option<i64>)) -> Vec<Value>>),
            (&bw, Box::new(|e: &(i64, i64, i64, String, i64, Option<i64>)| vec![Value::Int(bucket_start(Epoch::Unix, Bucket::Week, e.4)), Value::Text(e.3.clone())])),
        ] {
            let want = want_groups(d, account, filter.as_ref(), keyf.as_ref());
            for size in [1u32, 3, 50] {
                let text = format!("{}{}size={}", qt, if qt.is_empty() { "" } else { "&" }, size);
                let q = match parse_agg(decl, &pairs(&text)) {
                    Ok(q) => q,
                    Err(e) => {
                        c.check(false, &format!("{}: aggregate query {:?} refused: {:?}", label, text, e.iter().map(|i| i.code.code()).collect::<Vec<_>>()));
                        continue;
                    }
                };
                let mut got: Vec<(Vec<Value>, i64, u64)> = Vec::new();
                let mut current = q.clone();
                let mut guard = 0;
                loop {
                    guard += 1;
                    if guard > 2000 {
                        c.check(false, "aggregate paging does not end");
                        break;
                    }
                    let page = match fetch_aggregate(decl, &current, Some(tenant), key, 100_000, &mut *select) {
                        Ok(p) => p,
                        Err(e) => {
                            c.check(false, &format!("{}: aggregate {:?}: {}", label, text, e.code()));
                            break;
                        }
                    };
                    c.check(page.groups.len() <= size as usize, "a page holds at most size groups");
                    c.check(page.group_count == want.len(), "group count");
                    let sum_all: i64 = want.iter().map(|g| g.1).sum();
                    let count_all: u64 = want.iter().map(|g| g.2).sum();
                    c.check(page.total.sums() == [sum_all] && page.total.count() == count_all, &format!("{}: totals of {:?}", label, text));
                    for g in page.groups.iter() {
                        got.push((g.key().to_vec(), g.sums()[0], g.count()));
                    }
                    if decl.name() == "hours_by_project" {
                        for g in page.groups.iter() {
                            let id = match g.key()[0] {
                                Value::Int(v) => v,
                                _ => -1,
                            };
                            let want_name = d.projects.iter().find(|p| p.0 == id && p.1 == account).map(|p| p.2.clone()).unwrap_or_default();
                            let shown = cascabel_lists_web::agg::group_text(decl, &page.lookups, 0, &g.key()[0]);
                            c.check(shown == want_name, &format!("{}: joined group name {} (account {})", label, id, account));
                        }
                    }
                    if size == 3 && current.page() == 1 {
                        let base = || PathBuilder::from_static(b"/report").unwrap();
                        let html = String::from_utf8_lossy(agg_table(decl, &current, &page, &base).as_bytes()).to_string();
                        c.check(html.contains("<tfoot>") && html.contains(">Total<") && html.contains(">sum of minutes<"), &format!("{}: aggregate table {}", label, html));
                        c.check(!html.contains("=cmd()") || html.contains(">=cmd()<"), "aggregate cells are text");
                        if page.next.is_some() {
                            c.check(html.contains("rel=\"next\"") && html.contains("page=2"), "aggregate pager");
                        }
                    }
                    match page.next {
                        Some(n) => current = n,
                        None => break,
                    }
                }
                let same = got.len() == want.len()
                    && got.iter().zip(want.iter()).all(|(a, b)| cascabel_lists::key_cmp(&a.0, &b.0) == 0 && a.1 == b.1 && a.2 == b.2);
                c.check(same, &format!("{}: aggregate pages of {} {:?} (account {}) = brute force ({} vs {})", label, decl.name(), text, account, got.len(), want.len()));
            }
            // The row list's own count agrees with the totals.
            let rq = parse(&edecl, &pairs(&format!("{}{}size=100", qt, if qt.is_empty() { "" } else { "&" }))).ok().unwrap();
            let mut rows = 0u64;
            let mut current = rq;
            loop {
                match fetch(&edecl, &current, Some(tenant), key, &mut *select) {
                    Ok(p) => {
                        rows += p.rows.len() as u64;
                        match p.next {
                            Some(n) => current = n,
                            None => break,
                        }
                    }
                    Err(_) => {
                        c.check(false, "row list walk");
                        break;
                    }
                }
            }
            c.check(rows == want.iter().map(|g| g.2).sum::<u64>(), &format!("{}: row list count = aggregate total ({:?})", label, qt));
            // CSV: the groups and the totals, as the table shows them.
            let q = parse_agg(decl, &pairs(qt)).ok().unwrap();
            match export_agg_csv(decl, &q, Some(tenant), key, 100_000, &mut *select) {
                Ok(bytes) => {
                    let recs = parse_csv(&bytes).ok().unwrap_or_default();
                    c.check(recs.len() == want.len() + 2, &format!("{}: aggregate CSV rows ({} vs {})", label, recs.len(), want.len() + 2));
                    let last = recs.last().map(|r| r.iter().map(|x| String::from_utf8_lossy(x).to_string()).collect::<Vec<_>>()).unwrap_or_default();
                    let sum_all: i64 = want.iter().map(|g| g.1).sum();
                    let count_all: u64 = want.iter().map(|g| g.2).sum();
                    let mins = format!("{}:{:02}", sum_all / 60, sum_all % 60);
                    c.check(last.first().map(|s| s.as_str()) == Some("Total") && last[last.len() - 2] == mins && last[last.len() - 1] == count_all.to_string(), &format!("{}: CSV totals {:?}", label, last));
                    let mut ok_rows = true;
                    for (r, g) in recs.iter().skip(1).zip(want.iter()) {
                        let cells: Vec<String> = r.iter().map(|x| String::from_utf8_lossy(x).to_string()).collect();
                        let mins = format!("{}:{:02}", g.1 / 60, g.1 % 60);
                        if cells[cells.len() - 2] != mins || cells[cells.len() - 1] != g.2.to_string() {
                            ok_rows = false;
                        }
                        if cells.iter().any(|x| x.starts_with('=')) {
                            ok_rows = false;
                        }
                    }
                    c.check(ok_rows, &format!("{}: CSV groups = table groups, neutralised", label));
                }
                Err(e) => c.check(false, &format!("{}: aggregate CSV: {}", label, e.code())),
            }
        }
    }
    // Row bound: refused, not cut short.
    let q = parse_agg(&bp, &[]).ok().unwrap();
    c.check(matches!(fetch_aggregate(&bp, &q, Some(tenant), key, 3, &mut *select), Err(WebError::TooManyRows)), "aggregate past its row bound is refused");
    c.check(matches!(fetch_aggregate(&bp, &q, None, key, 100_000, &mut *select), Err(WebError::List(ListError::TenantRequired))), "aggregate without a tenant is refused");
}

// ---- the aggregate codec, overflow, describe ----------------------------------------------

fn agg_codec_checks(c: &mut Checks, s: &Schema) {
    let bp = by_project(s);
    let refused = |text: &str| -> Vec<QueryCode> {
        match parse_agg(&bp, &pairs(text)) {
            Ok(_) => Vec::new(),
            Err(e) => e.iter().map(|i| i.code).collect(),
        }
    };
    c.check(refused("sort=person") == vec![QueryCode::UnknownParam], "aggregate refuses sort");
    c.check(refused("after=abcd") == vec![QueryCode::UnknownParam], "aggregate refuses after");
    c.check(refused("size=51") == vec![QueryCode::OutOfRange], "aggregate size above its maximum");
    c.check(refused("size=0") == vec![QueryCode::OutOfRange], "aggregate size 0");
    c.check(refused("size=2&size=3") == vec![QueryCode::DuplicateParam], "aggregate size twice");
    c.check(refused("page=0") == vec![QueryCode::OutOfRange], "aggregate page 0");
    c.check(refused("page=x") == vec![QueryCode::Malformed], "aggregate page malformed");
    c.check(refused("nope=1") == vec![QueryCode::UnknownParam], "base list issues come through");
    c.check(refused("account=1") == vec![QueryCode::UnknownParam], "the tenant column is not a parameter");
    c.check(refused("spent_day.min=x&sort=a") == vec![QueryCode::UnknownParam, QueryCode::Malformed], "every issue reported");
    // Random queries round-trip through print_agg.
    let mut rng = Rng(0xA66);
    let keys = ["size", "page", "person", "spent_day.min", "spent_day.max", "project", "sort", "zz", "after"];
    let vals = ["1", "3", "50", "51", "0", "ana", "bo", "19720", "x", "", "2"];
    let (mut accepted, mut refused_n) = (0, 0);
    for _ in 0..5000 {
        let k = 1 + rng.below(4);
        let mut ps = Vec::new();
        for _ in 0..k {
            ps.push((keys[rng.below(keys.len() as u64) as usize].to_string(), vals[rng.below(vals.len() as u64) as usize].to_string()));
        }
        match parse_agg(&bp, &ps) {
            Ok(q) => {
                accepted += 1;
                let back = parse_agg(&bp, &print_agg(&bp, &q));
                let same = match &back {
                    Ok(b) => b.size() == q.size() && b.page() == q.page() && cascabel_lists::query_eq(b.rows(), q.rows()) && print_agg(&bp, b) == print_agg(&bp, &q),
                    Err(_) => false,
                };
                c.check(same, &format!("aggregate round trip of {:?}", ps));
                c.check(q.size() >= 1 && q.size() <= bp.max_size(), "aggregate size within bounds");
            }
            Err(e) => {
                refused_n += 1;
                c.check(!e.is_empty(), "a refusal has issues");
            }
        }
    }
    println!("aggregate codec: {} random queries accepted and round-tripped, {} refused", accepted, refused_n);
    // Overflow refuses the aggregate; totals and groups are never wrapped.
    let e = entries(s);
    let big = ok(aggregate("big_sum").group(E_PERSON).sum(E_BIG).finish(&e), "big_sum");
    let def = Arc::clone(s.entity(ENTRY).unwrap());
    let row = |id: i64, person: &str, v: i64| -> Row {
        match db_schema::row_check(&def, id, vec![Value::Int(1), Value::Int(1), Value::Text(person.into()), Value::Int(1), Value::Null, Value::Int(v)]) {
            Ok(r) => r,
            Err(e) => panic!("row {}: {:?}", id, e.iter().map(|i| i.detail.clone()).collect::<Vec<_>>()),
        }
    };
    let mut g = cascabel_lists::grouping(&big);
    c.check(g.add(&big, &row(1, "a", i64::MAX)).is_ok(), "first big row");
    c.check(matches!(g.add(&big, &row(2, "b", 1)), Err(ListError::SumOverflow)), "total overflow refused");
    c.check(g.group_count() == 1 && g.total().count() == 1 && g.total().sums() == [i64::MAX], "a refused row changes nothing");
    c.check(g.add(&big, &row(3, "b", -5)).is_ok() && g.total().sums() == [i64::MAX - 5], "negative sums");
    c.check(matches!(g.add(&big, &row(4, "a", 1)), Err(ListError::SumOverflow)) || g.total().sums() == [i64::MAX - 4], "group overflow refused");
    let other = by_project(s);
    c.check(matches!(g.add(&other, &row(5, "a", 1)), Err(ListError::Mismatch)), "another aggregate's groups refused");
    // Same name, other shape: refused, so no group or total loses a sum.
    let two = ok(aggregate("twin").group(E_PERSON).sum(E_MINUTES).sum(E_BIG).finish(&e), "twin two sums");
    let one = ok(aggregate("twin").group(E_PERSON).sum(E_MINUTES).finish(&e), "twin one sum");
    let regrouped = ok(aggregate("twin").group(E_PROJECT).sum(E_MINUTES).sum(E_BIG).finish(&e), "twin other group");
    let mut g = cascabel_lists::grouping(&two);
    c.check(g.add(&two, &row(1, "a", 3)).is_ok(), "twin: first row");
    c.check(matches!(g.add(&one, &row(2, "a", 4)), Err(ListError::Mismatch)), "same name, fewer sums refused");
    c.check(matches!(g.add(&regrouped, &row(3, "a", 4)), Err(ListError::Mismatch)), "same name, other group refused");
    let done = g.finish();
    c.check(done.total().sums().len() == 2 && done.total().count() == 1 && done.rows().iter().all(|r| r.sums().len() == 2), "twin: totals and groups keep both sums");
    // Group order and paging on many random keys.
    let mut g = cascabel_lists::grouping(&big);
    let mut rng = Rng(77);
    for i in 0..3000 {
        let p = format!("p{}", rng.below(400));
        let _ = g.add(&big, &row(i + 1, &p, rng.below(1000) as i64));
    }
    let g = g.finish();
    let sorted = g.rows().windows(2).all(|w| cascabel_lists::key_cmp(w[0].key(), w[1].key()) < 0);
    let sum_groups: i64 = g.rows().iter().map(|r| r.sums()[0]).sum();
    let count_groups: u64 = g.rows().iter().map(|r| r.count()).sum();
    c.check(sorted && sum_groups == g.total().sums()[0] && count_groups == 3000 && g.total().count() == 3000, "groups sorted, totals = sums of groups");
    let q7 = parse_agg(&big, &pairs("size=7")).ok().unwrap();
    let mut joined = Vec::new();
    let mut p = Some(q7);
    while let Some(q) = p {
        let (slice, more) = g.page(&q);
        joined.extend(slice.iter().map(|r| r.key().to_vec()));
        p = if more { q.with_page(q.page() + 1) } else { None };
    }
    c.check(joined.len() == g.rows().len() && joined.iter().zip(g.rows()).all(|(a, b)| cascabel_lists::key_cmp(a, b.key()) == 0), "group pages joined = all groups");
    let past = parse_agg(&big, &pairs("page=10000")).ok().unwrap();
    c.check(g.page(&past).0.is_empty() && !g.page(&past).1, "a page past the end is empty");
    // Grouping cost does not depend on row order: 100000 distinct keys arriving in descending
    // order (the worst case for insertion into one sorted vector) take about as long as ascending.
    let n = 100_000i64;
    let keyed: Vec<Row> = (0..n).map(|i| row(i + 1, &format!("p{:07}", n - i), 1)).collect();
    let time = |rows: &mut dyn Iterator<Item = &Row>| -> (std::time::Duration, usize, bool) {
        let mut g = cascabel_lists::grouping(&big);
        let t = std::time::Instant::now();
        for r in rows {
            let _ = g.add(&big, r);
        }
        let g = g.finish();
        let el = t.elapsed();
        let sorted = g.rows().windows(2).all(|w| cascabel_lists::key_cmp(w[0].key(), w[1].key()) < 0);
        (el, g.rows().len(), sorted && g.total().count() == n as u64)
    };
    let (desc, dn, dok) = time(&mut keyed.iter());
    let (asc, an, aok) = time(&mut keyed.iter().rev());
    c.check(dn == n as usize && an == n as usize && dok && aok, "100000 groups in either order, sorted, all counted");
    c.check(
        desc <= asc * 4 + std::time::Duration::from_millis(500),
        &format!("descending keys group in {:?}, ascending in {:?}: no quadratic insert", desc, asc),
    );
}

fn describe_checks(c: &mut Checks, s: &Schema) {
    let p = projects(s);
    let md = describe_markdown(&p);
    c.check(md.contains("| client_name | client | clients | client | name | text <= 80 bytes | scoped: the lookup carries the tenant comparison first |"), &format!("describe: joined column row: {}", md));
    c.check(md.contains("- Format of `hourly_rate_minor`: money USD (minor units)"), "describe: money format");
    c.check(md.contains("- Format of `status`: labels active = Active, archived = <b>Archived</b>"), "describe: labels");
    let barred = ok(list("barred", PROJECT).tenant(P_ACCOUNT).labels(P_STATUS, &["A | b", "B \\ c"]).finish(s), "barred");
    let bmd = describe_markdown(&barred);
    c.check(bmd.contains("labels active = A \\| b, archived = B \\\\ c"), &format!("describe: a bar in a label is escaped: {}", bmd));
    c.check(cascabel_lists_web::md_cell("x|y\nz\\") == "x\\|y z\\\\", "md_cell escapes bars, backslashes and control characters");
    c.check(md.contains("in order: id, name, hourly_rate_minor, status, client_name."), "describe: column order includes the join");
    let js = String::from_utf8_lossy(&describe_json(&p)).to_string();
    c.check(cascabel_json::decode(js.as_bytes()).is_ok(), "describe JSON decodes");
    c.check(js.contains("\"joins\":[{\"name\":\"client_name\",\"through\":\"client\",\"list\":\"clients\"") && js.contains("\"scoped\":true"), &format!("describe JSON joins: {}", js));
    c.check(js.contains("\"columns\":[\"name\",\"hourly_rate_minor\",\"status\",\"client_name\"]"), "describe JSON columns");
    let e = entries(s);
    let me = describe_markdown(&e);
    c.check(me.contains("- Format of `spent_day`: date (days since 1970-01-01)") && me.contains("- Format of `minutes`: duration H:MM (minutes)"), "describe: date and duration");
    let bw = by_week(s);
    let am = describe_agg_markdown(&bw);
    c.check(am.contains("| spent_day (week) | group | spent_day | int 0..40000 | week (from Monday) | date (days since 1970-01-01) |"), &format!("describe aggregate group: {}", am));
    c.check(am.contains("| sum of minutes | sum | minutes | int 0..1440 | | duration H:MM (minutes) |") && am.contains("| count | count |"), "describe aggregate sum and count");
    let bp = by_project(s);
    let pm = describe_agg_markdown(&bp);
    c.check(pm.contains("| project_name | group | project | ref |  | joined: `project`.`name` through list `projects` |"), &format!("describe aggregate joined group: {}", pm));
    let aj = String::from_utf8_lossy(&describe_agg_json(&bw)).to_string();
    c.check(cascabel_json::decode(aj.as_bytes()).is_ok() && aj.contains("\"bucket\":\"week (from Monday)\""), &format!("describe aggregate JSON: {}", aj));
    let _ = (Cell::int(0), ListQuery::clone, AggQuery::clone);
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    let s = schema();
    let key = Hmac::new(b"a list cursor key for the columns check");
    format_checks(&mut c);
    decl_checks(&mut c, &s);
    lookup_checks(&mut c, &s, &key);
    agg_codec_checks(&mut c, &s);
    describe_checks(&mut c, &s);
    let n: usize = match std::env::args().nth(1) {
        Some(a) => a.parse().unwrap_or(1500),
        None => 1500,
    };
    backend_suite(&mut c, db_sqlite::MemBackend::new(), "memory", n);
    sqlite_suite(&mut c, n);
    if c.failed == 0 {
        println!("lists columns check: {} checks, 0 failed", c.passed);
    } else {
        println!("lists columns check: {} checks, {} failed", c.passed + c.failed, c.failed);
        std::process::exit(1);
    }
}

#[cfg(feature = "sqlite")]
fn sqlite_suite(c: &mut Checks, n: usize) {
    let dir = std::env::var("LISTS_SCRATCH").unwrap_or_else(|_| ".".to_string());
    let path = format!("{}/lists_columns_check.db", dir);
    let _ = std::fs::remove_file(&path);
    backend_suite(c, db_sqlite::SqliteBackend::file(&path), "sqlite", n);
}

#[cfg(not(feature = "sqlite"))]
fn sqlite_suite(_c: &mut Checks, _n: usize) {
    println!("sqlite: not built (build with --feature lists_columns_check/sqlite)");
}
