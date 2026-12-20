//! Deterministic drift suite comparing `db_postgres_wire::sql::select_text` against
//! `db_query::render` + `db_postgres_wire::sql::translate` across:
//! - 300 PRNG-generated legal filter trees (all `Filter` and `CmpOp` variants, nested junctions,
//!   empty `And`/`Or`, value-independence sanity with SQL-metacharacter values),
//! - exhaustive `CmpOp` x `ColumnType` and 0/1/2-column `ORDER BY` matrices,
//! - invalid inputs (exact `Ok`/`Err` and `DbError::Misuse` message parity),
//! - maximum filter nesting depth (`MAX_FILTER_DEPTH` 32 vs 33),
//! - placeholder counts (`0, 1, 7, 8, 97, 98, 498, 500, 997` filter params, and `998` rejected),
//! - quoted identifiers (SQL keywords, digits/underscores, 48-byte max, `pg_*`, raw `translate`),
//! - nullable multi-column orders (verifying the exact intentional `fbe0196` `Col::Id` mapping),
//! - pagination boundaries (`limit` = `None`, `0`, `1`, `2`, `100`, `i64::MAX`, `i64::MAX+1`;
//!   `offset` = `0`, `1`, `2`, `100`, `i64::MAX`, `i64::MAX+1`),
//! - contrast checks for `db_postgres_wire::page::{select, lookup}` identifier rules.

use db_postgres_wire::page;
use db_postgres_wire::sql::{select_text, translate, TranslateError};
use db_query::{
    render, Col, DbError, Dir, Filter, Select, Statement, MAX_FILTER_DEPTH, MAX_IN_VALUES,
    MAX_PARAMS,
};
use db_schema::example::NOTE;
use db_schema::{
    CmpOp, EntityDef, FieldDef, FieldType, OnDelete, Schema, Value, MAX_NAME_BYTES, MIN_INT,
};
use db_sqlite::conformance::Checks;

use super::s;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_u64() % (n as u64)) as usize
        }
    }

    fn coin(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }
}

fn values_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Real(x), Value::Real(y)) => x.to_bits() == y.to_bits(),
        (Value::Text(x), Value::Text(y)) => x == y,
        (Value::Blob(x), Value::Blob(y)) => x == y,
        _ => false,
    }
}

fn params_eq(a: &[Value], b: &[Value]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| values_eq(x, y))
}

fn sel(
    entity: usize,
    filter: Filter,
    order: Vec<(Col, Dir)>,
    limit: Option<u64>,
    offset: u64,
) -> Select {
    Select { entity, filter, order, limit, offset }
}

fn fdef(name: &str, ty: FieldType, nullable: bool) -> FieldDef {
    FieldDef { name: s(name), ty, nullable, default: None }
}

fn long_ident() -> String {
    let mut name = String::with_capacity(MAX_NAME_BYTES);
    name.push('a');
    for i in 1..MAX_NAME_BYTES {
        let ch = match i % 3 {
            0 => '_',
            1 => (b'0' + ((i % 10) as u8)) as char,
            _ => (b'a' + ((i % 26) as u8)) as char,
        };
        name.push(ch);
    }
    name
}

/// Entity 0: reserved SQL keywords, digits/underscores, 48-byte max identifier, `pg_*` field,
/// nullable and non-nullable fields covering every `FieldType` variant.
/// Entity 1: simple ref target `"user"`.
fn drift_schema() -> Schema {
    let target = EntityDef {
        name: s("user"),
        fields: vec![fdef("where", FieldType::Text { min_len: 0, max_len: 32 }, false)],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    let main = EntityDef {
        name: s("order"),
        fields: vec![
            // 0: nullable Int (keyword name)
            fdef("limit", FieldType::Int { min: MIN_INT, max: i64::MAX }, true),
            // 1: non-nullable Int (digits/underscore name)
            fdef("col_0_1", FieldType::Int { min: -1000, max: 1000 }, false),
            // 2: nullable Bool (keyword name)
            fdef("true", FieldType::Bool, true),
            // 3: non-nullable Real (keyword name)
            fdef("offset", FieldType::Real, false),
            // 4: nullable Text (keyword name)
            fdef("select", FieldType::Text { min_len: 0, max_len: 128 }, true),
            // 5: non-nullable Text (keyword name)
            fdef("desc", FieldType::Text { min_len: 0, max_len: 128 }, false),
            // 6: nullable Blob (48-byte max legal identifier)
            fdef(&long_ident(), FieldType::Blob { max_len: 128 }, true),
            // 7: non-nullable Enum (keyword name)
            fdef(
                "asc",
                FieldType::Enum { names: vec![s("draft"), s("null"), s("limit")] },
                false,
            ),
            // 8: nullable Ref (`pg_*` name: legal for `is_identifier`, refused by `pg_name_ok`)
            fdef(
                "pg_parent_0",
                FieldType::Ref { entity: s("user"), on_delete: OnDelete::SetNull },
                true,
            ),
        ],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    match Schema::new(vec![main, target]) {
        Ok(sc) => sc,
        Err(_) => Schema::empty(),
    }
}

/// Independent scanner verifying placeholder indices outside `"quoted identifiers"` and
/// ensuring no `?`, bare digits, `;`, `--`, `/*`, `\`, `$` without positive digits, control
/// bytes, or non-ASCII bytes leak into SQL text.
fn extract_placeholders(sql: &str, prefix: u8) -> Result<Vec<usize>, String> {
    let bytes = sql.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            i += 1;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                        i += 2;
                    } else {
                        i += 1;
                        closed = true;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            if !closed {
                return Err(s("unterminated identifier quote"));
            }
        } else if b == prefix {
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == start || bytes[start] == b'0' {
                return Err(format!("bad placeholder at byte {}", start));
            }
            if i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                return Err(format!("trailing word char after placeholder at byte {}", i));
            }
            let num: usize = std::str::from_utf8(&bytes[start..i])
                .map_err(|_| s("utf8"))?
                .parse()
                .map_err(|_| s("overflow"))?;
            out.push(num);
        } else if b == b';' || b == b'\\' || b < 32 || b >= 128 {
            return Err(format!("forbidden byte {} at {}", b, i));
        } else if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            return Err(format!("comment -- at {}", i));
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            return Err(format!("comment /* at {}", i));
        } else {
            i += 1;
        }
    }
    Ok(out)
}

fn verify_monotonic_placeholders(sql: &str, prefix: u8, expected_len: usize) -> Result<(), String> {
    let ids = extract_placeholders(sql, prefix)?;
    if ids.len() != expected_len {
        return Err(format!("placeholder count {} != params.len() {}", ids.len(), expected_len));
    }
    for (idx, got) in ids.iter().enumerate() {
        let want = idx + 1;
        if *got != want {
            return Err(format!("placeholder[{}] = {}, want {}", idx, got, want));
        }
    }
    Ok(())
}

/// Splits a rendered SELECT SQL into `(prefix_through_where, order_by_items, limit_offset_suffix)`.
/// Returns `None` if the expected structure is missing.
fn split_select_clauses(sql: &str) -> Option<(&str, &str, &str)> {
    let ord_pos = sql.find(" ORDER BY ")?;
    let lim_marker = " LIMIT ";
    let lim_rel = sql[ord_pos + 10..].find(lim_marker)?;
    let lim_pos = ord_pos + 10 + lim_rel;
    Some((&sql[..ord_pos], &sql[ord_pos + 10..lim_pos], &sql[lim_pos..]))
}

/// Exact documented canonical mapping from `translate(render(Select))` ORDER BY clause
/// to `select_text(Select)` ORDER BY clause (commit `fbe0196`):
/// - Keep every `Col::Field(_)` item before the first `"id" ` item verbatim (with explicit
///   `NULLS FIRST` / `NULLS LAST`).
/// - At the first `"id" ` item, omit `NULLS FIRST` / `NULLS LAST` and drop all trailing items
///   (since `"id"` is a `NOT NULL PRIMARY KEY` B-tree index in PostgreSQL).
fn canonical_pg_order(translated_order: &str) -> Result<String, String> {
    let mut kept: Vec<&str> = Vec::new();
    for item in translated_order.split(", ") {
        if item == "\"id\" ASC NULLS FIRST" {
            kept.push("\"id\" ASC");
            return Ok(kept.join(", "));
        } else if item == "\"id\" DESC NULLS LAST" {
            kept.push("\"id\" DESC");
            return Ok(kept.join(", "));
        } else if item.starts_with("\"id\" ") {
            return Err(format!("unexpected translated id order item: {}", item));
        } else {
            kept.push(item);
        }
    }
    Err(format!("translated ORDER BY missing trailing id tie-breaker: {}", translated_order))
}

fn error_pair_matches(a: &DbError, b: &DbError) -> bool {
    match (a, b) {
        (DbError::Misuse(ma), DbError::Misuse(mb)) => ma == mb,
        _ => db_query::describe(a) == db_query::describe(b),
    }
}

/// Checks full drift agreement between `select_text` and `render`+`translate` for one `Select`.
/// On `Ok`, returns the parameter count.
fn assert_drift_pair(c: &mut Checks, schema: &Schema, q: &Select, label: &str) -> Option<usize> {
    let new_res = select_text(schema, q);
    let old_res = render(schema, &Statement::Select(q.clone()));
    match (new_res, old_res) {
        (Err(ne), Err(oe)) => {
            c.ok(
                error_pair_matches(&ne, &oe),
                &format!(
                    "drift err mismatch [{}]: new={} old={}",
                    label,
                    db_query::describe(&ne),
                    db_query::describe(&oe)
                ),
            );
            None
        }
        (Ok(_), Err(oe)) => {
            c.fail(format!(
                "drift Ok/Err mismatch [{}]: select_text=Ok render=Err({})",
                label,
                db_query::describe(&oe)
            ));
            None
        }
        (Err(ne), Ok(_)) => {
            c.fail(format!(
                "drift Err/Ok mismatch [{}]: select_text=Err({}) render=Ok",
                label,
                db_query::describe(&ne)
            ));
            None
        }
        (Ok(new_r), Ok(old_r)) => {
            let old_pg = match translate(&old_r.sql) {
                Ok(sql) => sql,
                Err(e) => {
                    c.fail(format!("drift translate refused render output [{}]: {}", label, e.code()));
                    return None;
                }
            };
            let params_ok = params_eq(&new_r.params, &old_r.params);
            let old_ph = verify_monotonic_placeholders(&old_r.sql, b'?', old_r.params.len());
            let old_pg_ph = verify_monotonic_placeholders(&old_pg, b'$', old_r.params.len());
            let new_ph = verify_monotonic_placeholders(&new_r.sql, b'$', new_r.params.len());
            let clauses_ok = match (split_select_clauses(&new_r.sql), split_select_clauses(&old_pg)) {
                (Some((np, no, ns)), Some((op, oo, os))) => match canonical_pg_order(oo) {
                    Ok(want_o) => {
                        let same_prefix = np == op;
                        let same_order = no == want_o;
                        let same_suffix = ns == os;
                        if !(same_prefix && same_order && same_suffix) {
                            c.fail(format!(
                                "drift SQL mismatch [{}]: prefix_eq={} order_eq={} (got {:?} want {:?}) suffix_eq={} (got {:?} want {:?})",
                                label, same_prefix, same_order, no, want_o, same_suffix, ns, os
                            ));
                            false
                        } else {
                            true
                        }
                    }
                    Err(e) => {
                        c.fail(format!("drift canonical_pg_order [{}]: {}", label, e));
                        false
                    }
                },
                _ => {
                    c.fail(format!("drift clause split failed [{}]: new={:?} old={:?}", label, new_r.sql, old_pg));
                    false
                }
            };
            let no_qmark_in_new = !new_r.sql.contains('?') || has_only_quoted_char(&new_r.sql, b'?');
            let no_dollar_in_old = !old_r.sql.contains('$') || has_only_quoted_char(&old_r.sql, b'$');
            c.ok(
                params_ok
                    && old_ph.is_ok()
                    && old_pg_ph.is_ok()
                    && new_ph.is_ok()
                    && clauses_ok
                    && no_qmark_in_new
                    && no_dollar_in_old,
                &format!(
                    "drift [{}]: params={} old_ph={:?} old_pg_ph={:?} new_ph={:?} qmark_clean={} dollar_clean={}",
                    label, params_ok, old_ph, old_pg_ph, new_ph, no_qmark_in_new, no_dollar_in_old
                ),
            );
            Some(new_r.params.len())
        }
    }
}

fn has_only_quoted_char(sql: &str, ch: u8) -> bool {
    let bytes = sql.as_bytes();
    let mut in_q = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            if in_q && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                i += 2;
                continue;
            }
            in_q = !in_q;
        } else if !in_q && b == ch {
            return false;
        }
        i += 1;
    }
    true
}

fn random_col(rng: &mut Rng) -> Col {
    match rng.below(10) {
        0 => Col::Id,
        k => Col::Field(k - 1),
    }
}

fn random_op(rng: &mut Rng) -> CmpOp {
    match rng.below(6) {
        0 => CmpOp::Eq,
        1 => CmpOp::Ne,
        2 => CmpOp::Lt,
        3 => CmpOp::Le,
        4 => CmpOp::Gt,
        _ => CmpOp::Ge,
    }
}

fn random_value_for(col: &Col, rng: &mut Rng, alt: bool) -> Value {
    match col {
        Col::Id | Col::Field(0) | Col::Field(1) | Col::Field(2) | Col::Field(8) => {
            if alt {
                match rng.below(5) {
                    0 => Value::Int(i64::MIN),
                    1 => Value::Int(i64::MAX),
                    2 => Value::Int(0),
                    3 => Value::Int(-999),
                    _ => Value::Int(123456),
                }
            } else {
                match rng.below(5) {
                    0 => Value::Int(1),
                    1 => Value::Int(-1),
                    2 => Value::Int(42),
                    3 => Value::Int(MIN_INT),
                    _ => Value::Int(7),
                }
            }
        }
        Col::Field(3) => {
            if alt {
                match rng.below(4) {
                    0 => Value::Real(-0.0),
                    1 => Value::Real(f64::INFINITY),
                    2 => Value::Real(f64::NEG_INFINITY),
                    _ => Value::Real(3.14159),
                }
            } else {
                match rng.below(4) {
                    0 => Value::Real(0.0),
                    1 => Value::Real(-1.5),
                    2 => Value::Real(1e12),
                    _ => Value::Real(0.25),
                }
            }
        }
        Col::Field(4) | Col::Field(5) | Col::Field(7) => {
            if alt {
                match rng.below(4) {
                    0 => Value::Text(s("' OR 1=1; DROP TABLE \"order\"; -- $1 ?2 ASC DESC LIMIT 5")),
                    1 => Value::Text(s("")),
                    2 => Value::Text(s("/* comment */ \\ \n \u{00e9}")),
                    _ => Value::Text(s("null")),
                }
            } else {
                match rng.below(4) {
                    0 => Value::Text(s("draft")),
                    1 => Value::Text(s("limit")),
                    2 => Value::Text(s("alpha")),
                    _ => Value::Text(s("z_0")),
                }
            }
        }
        _ => {
            if alt {
                Value::Blob(vec![0, 1, 255, b'\'', b'"', b';', b'$', b'?'])
            } else {
                Value::Blob(vec![10, 20, 30])
            }
        }
    }
}

fn gen_filter(rng: &mut Rng, depth: usize, max_depth: usize, alt: bool) -> Filter {
    if depth >= max_depth {
        return match rng.below(4) {
            0 => Filter::All,
            1 => {
                let col = random_col(rng);
                Filter::Cmp { col: col.clone(), op: random_op(rng), value: random_value_for(&col, rng, alt) }
            }
            2 => Filter::IsNull(random_col(rng)),
            _ => Filter::NotNull(random_col(rng)),
        };
    }
    match rng.below(8) {
        0 => Filter::All,
        1 => {
            let col = random_col(rng);
            Filter::Cmp { col: col.clone(), op: random_op(rng), value: random_value_for(&col, rng, alt) }
        }
        2 => {
            let col = random_col(rng);
            let n = 1 + rng.below(6);
            let mut vals = Vec::with_capacity(n);
            for _ in 0..n {
                vals.push(random_value_for(&col, rng, alt));
            }
            Filter::In { col, values: vals }
        }
        3 => Filter::IsNull(random_col(rng)),
        4 => Filter::NotNull(random_col(rng)),
        5 => {
            // Includes empty And([]) ~20% of the time.
            let n = if rng.below(5) == 0 { 0 } else { 1 + rng.below(3) };
            let mut parts = Vec::with_capacity(n);
            for _ in 0..n {
                parts.push(gen_filter(rng, depth + 1, max_depth, alt));
            }
            Filter::And(parts)
        }
        6 => {
            // Includes empty Or([]) ~20% of the time.
            let n = if rng.below(5) == 0 { 0 } else { 1 + rng.below(3) };
            let mut parts = Vec::with_capacity(n);
            for _ in 0..n {
                parts.push(gen_filter(rng, depth + 1, max_depth, alt));
            }
            Filter::Or(parts)
        }
        _ => Filter::Not(Box::new(gen_filter(rng, depth + 1, max_depth, alt))),
    }
}

fn gen_order(rng: &mut Rng) -> Vec<(Col, Dir)> {
    let n = rng.below(6);
    let mut order = Vec::with_capacity(n);
    for _ in 0..n {
        let dir = if rng.coin() { Dir::Asc } else { Dir::Desc };
        order.push((random_col(rng), dir));
    }
    order
}

fn gen_limit(rng: &mut Rng) -> Option<u64> {
    match rng.below(6) {
        0 => None,
        1 => Some(0),
        2 => Some(1),
        3 => Some(10),
        4 => Some(i64::MAX as u64),
        _ => Some(1 + (rng.next_u64() % 1000)),
    }
}

fn gen_offset(rng: &mut Rng) -> u64 {
    match rng.below(5) {
        0 => 0,
        1 => 1,
        2 => 42,
        3 => i64::MAX as u64,
        _ => rng.next_u64() % 5000,
    }
}

fn generated_filter_tree_checks(c: &mut Checks, schema: &Schema) {
    let mut rng = Rng::new(0xC45C_AB31_2026_0A06);
    for i in 0..300 {
        // Generate paired trees with identical shape and different values (SQL-metacharacters in alt).
        let mut rng_alt = Rng(rng.0);
        let max_depth = 1 + (i % 6);
        let f1 = gen_filter(&mut rng, 0, max_depth, false);
        let f2 = gen_filter(&mut rng_alt, 0, max_depth, true);
        let order = gen_order(&mut rng);
        let limit = gen_limit(&mut rng);
        let offset = gen_offset(&mut rng);
        let q1 = sel(0, f1, order.clone(), limit, offset);
        let q2 = sel(0, f2, order, limit, offset);
        assert_drift_pair(c, schema, &q1, &format!("gen[{}]", i));
        // Q2 sanity: SQL text is independent of filter values (even with SQL metacharacters).
        if i % 10 == 0 {
            if let (Ok(r1), Ok(r2)) = (select_text(schema, &q1), select_text(schema, &q2)) {
                c.ok(
                    r1.sql == r2.sql && r1.params.len() == r2.params.len(),
                    &format!("value-independence [{}]", i),
                );
            } else {
                c.fail(format!("value-independence [{}]: unexpected error", i));
            }
        }
    }
}

fn exhaustive_matrix_checks(c: &mut Checks, schema: &Schema) {
    let ops = [CmpOp::Eq, CmpOp::Ne, CmpOp::Lt, CmpOp::Le, CmpOp::Gt, CmpOp::Ge];
    let sample_vals: Vec<(Col, Value)> = vec![
        (Col::Id, Value::Int(5)),
        (Col::Field(0), Value::Int(-7)),
        (Col::Field(1), Value::Int(0)),
        (Col::Field(2), Value::Int(1)),
        (Col::Field(3), Value::Real(-0.0)),
        (Col::Field(4), Value::Text(s("a'b\"c; -- $1 ?2"))),
        (Col::Field(5), Value::Text(s(""))),
        (Col::Field(6), Value::Blob(vec![0, 255])),
        (Col::Field(7), Value::Text(s("null"))),
        (Col::Field(8), Value::Int(99)),
    ];
    for (col, val) in &sample_vals {
        for op in &ops {
            let q = sel(
                0,
                Filter::Cmp { col: col.clone(), op: *op, value: val.clone() },
                vec![(col.clone(), Dir::Desc)],
                Some(5),
                0,
            );
            assert_drift_pair(c, schema, &q, "cmp_matrix");
        }
    }

    // All 0-, 1-, and 2-column order combinations across Id, nullable text, nullable int, non-null text.
    let cols = [Col::Id, Col::Field(4), Col::Field(0), Col::Field(5)];
    let dirs = [Dir::Asc, Dir::Desc];
    assert_drift_pair(c, schema, &sel(0, Filter::All, Vec::new(), None, 0), "order0");
    for c1 in &cols {
        for d1 in &dirs {
            assert_drift_pair(
                c,
                schema,
                &sel(0, Filter::All, vec![(c1.clone(), *d1)], Some(1), 0),
                "order1",
            );
            for c2 in &cols {
                for d2 in &dirs {
                    assert_drift_pair(
                        c,
                        schema,
                        &sel(0, Filter::All, vec![(c1.clone(), *d1), (c2.clone(), *d2)], None, 2),
                        "order2",
                    );
                }
            }
        }
    }

    // Multi-column nullable 3- and 4-column orders with Col::Id in every position.
    let multi: Vec<(&str, Vec<(Col, Dir)>)> = vec![
        (
            "3-col nullable no id",
            vec![(Col::Field(0), Dir::Asc), (Col::Field(4), Dir::Desc), (Col::Field(8), Dir::Asc)],
        ),
        (
            "3-col id first",
            vec![(Col::Id, Dir::Asc), (Col::Field(0), Dir::Desc), (Col::Field(4), Dir::Asc)],
        ),
        (
            "3-col id middle",
            vec![(Col::Field(0), Dir::Desc), (Col::Id, Dir::Desc), (Col::Field(4), Dir::Asc)],
        ),
        (
            "3-col id last",
            vec![(Col::Field(0), Dir::Asc), (Col::Field(4), Dir::Desc), (Col::Id, Dir::Desc)],
        ),
        (
            "4-col dup id",
            vec![
                (Col::Field(4), Dir::Asc),
                (Col::Id, Dir::Asc),
                (Col::Field(0), Dir::Desc),
                (Col::Id, Dir::Desc),
            ],
        ),
        (
            "4-col all nullable + id",
            vec![
                (Col::Field(0), Dir::Desc),
                (Col::Field(2), Dir::Asc),
                (Col::Field(6), Dir::Desc),
                (Col::Field(8), Dir::Asc),
            ],
        ),
    ];
    for (label, order) in multi {
        assert_drift_pair(c, schema, &sel(0, Filter::All, order, Some(10), 3), label);
    }
}

fn depth_boundary_checks(c: &mut Checks, schema: &Schema) {
    let wrap = |kind: usize, inner: Filter| match kind % 3 {
        0 => Filter::Not(Box::new(inner)),
        1 => Filter::And(vec![inner]),
        _ => Filter::Or(vec![inner]),
    };

    let build_chain = |depth: usize, mode: usize, leaf: Filter| -> Filter {
        let mut f = leaf;
        for i in 0..depth {
            let k = if mode == 3 { i } else { mode };
            f = wrap(k, f);
        }
        f
    };

    // Modes: 0=Not, 1=And, 2=Or, 3=alternating Not/And/Or.
    for mode in 0..4 {
        for depth in [0, 1, MAX_FILTER_DEPTH - 1, MAX_FILTER_DEPTH, MAX_FILTER_DEPTH + 1] {
            let leaf_cmp = Filter::Cmp { col: Col::Id, op: CmpOp::Eq, value: Value::Int(1) };
            let q = sel(0, build_chain(depth, mode, leaf_cmp), vec![(Col::Id, Dir::Desc)], Some(1), 0);
            let res = assert_drift_pair(c, schema, &q, &format!("depth mode={} d={}", mode, depth));
            if depth <= MAX_FILTER_DEPTH {
                c.ok(res == Some(3), &format!("depth ok mode={} d={}", mode, depth));
            } else {
                c.ok(res.is_none(), &format!("depth err mode={} d={}", mode, depth));
            }
        }
    }

    // Empty And/Or at depth 32 (legal) vs non-empty And/Or child at depth 33 (illegal).
    for is_and in [true, false] {
        let empty = if is_and { Filter::And(Vec::new()) } else { Filter::Or(Vec::new()) };
        let nonempty = if is_and { Filter::And(vec![Filter::All]) } else { Filter::Or(vec![Filter::All]) };
        let ok_q = sel(0, build_chain(MAX_FILTER_DEPTH, 0, empty), Vec::new(), Some(1), 0);
        let bad_q = sel(0, build_chain(MAX_FILTER_DEPTH, 0, nonempty), Vec::new(), Some(1), 0);
        let ok_res = assert_drift_pair(c, schema, &ok_q, &format!("empty_j_d32 and={}", is_and));
        let bad_res = assert_drift_pair(c, schema, &bad_q, &format!("nonempty_j_d32 and={}", is_and));
        c.ok(ok_res == Some(2), &format!("empty junction at depth 32 ok (and={})", is_and));
        c.ok(bad_res.is_none(), &format!("non-empty junction at depth 32 rejected (and={})", is_and));
    }

    // In list at depth 32 (ok) vs 33 (err).
    let in_leaf = Filter::In { col: Col::Field(0), values: vec![Value::Int(1), Value::Int(2)] };
    let in_d32_res = assert_drift_pair(c, schema, &sel(0, build_chain(MAX_FILTER_DEPTH, 0, in_leaf.clone()), Vec::new(), Some(1), 0), "in_d32");
    c.ok(in_d32_res == Some(4), "In at depth 32 ok");
    let in_d33_res = assert_drift_pair(c, schema, &sel(0, build_chain(MAX_FILTER_DEPTH + 1, 0, in_leaf), Vec::new(), Some(1), 0), "in_d33");
    c.ok(in_d33_res.is_none(), "In at depth 33 rejected");
}

fn make_n_param_filter(n: usize) -> Filter {
    if n == 0 {
        return Filter::All;
    }
    let mut remaining = n;
    let mut parts = Vec::new();
    while remaining > 0 {
        let take = if remaining > MAX_IN_VALUES { MAX_IN_VALUES } else { remaining };
        let vals = (0..take).map(|i| Value::Int(i as i64)).collect();
        parts.push(Filter::In { col: Col::Id, values: vals });
        remaining -= take;
    }
    if parts.len() == 1 {
        parts.remove(0)
    } else {
        Filter::And(parts)
    }
}

fn placeholder_count_checks(c: &mut Checks, schema: &Schema) {
    // Filter param counts yielding total params: 2, 3, 9, 10, 99, 100, 500, 502, 999 (MAX_PARAMS).
    for filter_params in [0usize, 1, 7, 8, 97, 98, 498, MAX_IN_VALUES, MAX_PARAMS - 2] {
        let q = sel(0, make_n_param_filter(filter_params), vec![(Col::Id, Dir::Asc)], Some(1), 0);
        let got = assert_drift_pair(c, schema, &q, &format!("params_ok_{}", filter_params + 2));
        c.ok(
            got == Some(filter_params + 2),
            &format!("params total={} accepted", filter_params + 2),
        );
    }
    // 998 filter params + 2 (limit, offset) = 1000 > MAX_PARAMS (999) -> rejected.
    let q_over = sel(0, make_n_param_filter(MAX_PARAMS - 1), vec![(Col::Id, Dir::Asc)], Some(1), 0);
    let over_res = assert_drift_pair(c, schema, &q_over, "params_over_1000");
    c.ok(over_res.is_none(), "params total=1000 rejected");
    // Single In list with 501 values (> MAX_IN_VALUES = 500) -> rejected.
    let over_in = Filter::In {
        col: Col::Id,
        values: (0..=MAX_IN_VALUES).map(|i| Value::Int(i as i64)).collect(),
    };
    let in_501_res = assert_drift_pair(c, schema, &sel(0, over_in, Vec::new(), Some(1), 0), "in_501");
    c.ok(in_501_res.is_none(), "In with 501 values rejected");
    // Two In lists of 500 each -> 1000 filter params -> rejected.
    let two_max_in = Filter::And(vec![
        Filter::In { col: Col::Id, values: (0..MAX_IN_VALUES).map(|i| Value::Int(i as i64)).collect() },
        Filter::In { col: Col::Id, values: (0..MAX_IN_VALUES).map(|i| Value::Int(i as i64)).collect() },
    ]);
    let two_in_res = assert_drift_pair(c, schema, &sel(0, two_max_in, Vec::new(), Some(1), 0), "two_in_500");
    c.ok(two_in_res.is_none(), "two In(500) lists (1002 total params) rejected");
}

fn pagination_checks(c: &mut Checks, schema: &Schema) {
    let limits = [None, Some(0u64), Some(1), Some(2), Some(100), Some(i64::MAX as u64)];
    let offsets = [0u64, 1, 2, 100, i64::MAX as u64];
    let orders: Vec<(&str, Vec<(Col, Dir)>)> = vec![
        ("empty", Vec::new()),
        ("id_desc", vec![(Col::Id, Dir::Desc)]),
        ("nullable_asc", vec![(Col::Field(0), Dir::Asc)]),
    ];
    for (ol, order) in &orders {
        for lim in &limits {
            for off in &offsets {
                let q = sel(0, Filter::All, order.clone(), *lim, *off);
                let got = assert_drift_pair(c, schema, &q, &format!("page {} {:?} {}", ol, lim, off));
                c.ok(got == Some(2), &format!("page params=2 {} {:?} {}", ol, lim, off));
            }
        }
    }
    // Overflowing limit / offset.
    let over_i64 = (i64::MAX as u64) + 1;
    for (label, lim, off) in [
        ("limit i64::MAX+1", Some(over_i64), 0),
        ("limit u64::MAX", Some(u64::MAX), 0),
        ("offset i64::MAX+1", Some(1), over_i64),
        ("offset u64::MAX", None, u64::MAX),
    ] {
        let ov_res = assert_drift_pair(c, schema, &sel(0, Filter::All, Vec::new(), lim, off), label);
        c.ok(ov_res.is_none(), &format!("pagination rejects {}", label));
    }
}

fn invalid_input_checks(c: &mut Checks, schema: &Schema) {
    let invalid: Vec<(&str, Select)> = vec![
        ("entity oob 2", sel(2, Filter::All, Vec::new(), Some(1), 0)),
        ("entity oob 999", sel(999, Filter::All, Vec::new(), Some(1), 0)),
        ("cmp field oob", sel(0, Filter::Cmp { col: Col::Field(9), op: CmpOp::Eq, value: Value::Int(1) }, Vec::new(), Some(1), 0)),
        ("in field oob", sel(0, Filter::In { col: Col::Field(99), values: vec![Value::Int(1)] }, Vec::new(), Some(1), 0)),
        ("is_null field oob", sel(0, Filter::IsNull(Col::Field(9)), Vec::new(), Some(1), 0)),
        ("not_null field oob", sel(0, Filter::NotNull(Col::Field(9)), Vec::new(), Some(1), 0)),
        ("order field oob alone", sel(0, Filter::All, vec![(Col::Field(9), Dir::Asc)], Some(1), 0)),
        ("order field oob before id", sel(0, Filter::All, vec![(Col::Field(9), Dir::Asc), (Col::Id, Dir::Desc)], Some(1), 0)),
        ("order field oob after id", sel(0, Filter::All, vec![(Col::Id, Dir::Desc), (Col::Field(9), Dir::Asc)], Some(1), 0)),
        ("cmp null value", sel(0, Filter::Cmp { col: Col::Field(0), op: CmpOp::Eq, value: Value::Null }, Vec::new(), Some(1), 0)),
        ("in contains null", sel(0, Filter::In { col: Col::Field(0), values: vec![Value::Int(1), Value::Null] }, Vec::new(), Some(1), 0)),
        ("empty in", sel(0, Filter::In { col: Col::Id, values: Vec::new() }, Vec::new(), Some(1), 0)),
        ("cmp int on text", sel(0, Filter::Cmp { col: Col::Field(4), op: CmpOp::Eq, value: Value::Int(1) }, Vec::new(), Some(1), 0)),
        ("cmp text on int", sel(0, Filter::Cmp { col: Col::Field(0), op: CmpOp::Eq, value: Value::Text(s("1")) }, Vec::new(), Some(1), 0)),
        ("cmp real on int", sel(0, Filter::Cmp { col: Col::Field(0), op: CmpOp::Eq, value: Value::Real(1.0) }, Vec::new(), Some(1), 0)),
        ("cmp blob on text", sel(0, Filter::Cmp { col: Col::Field(4), op: CmpOp::Eq, value: Value::Blob(vec![1]) }, Vec::new(), Some(1), 0)),
        ("cmp text on blob", sel(0, Filter::Cmp { col: Col::Field(6), op: CmpOp::Eq, value: Value::Text(s("x")) }, Vec::new(), Some(1), 0)),
        ("cmp int on real", sel(0, Filter::Cmp { col: Col::Field(3), op: CmpOp::Eq, value: Value::Int(1) }, Vec::new(), Some(1), 0)),
        ("cmp text on id", sel(0, Filter::Cmp { col: Col::Id, op: CmpOp::Eq, value: Value::Text(s("1")) }, Vec::new(), Some(1), 0)),
        ("in type mismatch second elem", sel(0, Filter::In { col: Col::Field(1), values: vec![Value::Int(1), Value::Text(s("2"))] }, Vec::new(), Some(1), 0)),
        ("cmp NaN", sel(0, Filter::Cmp { col: Col::Field(3), op: CmpOp::Eq, value: Value::Real(f64::NAN) }, Vec::new(), Some(1), 0)),
        ("in NaN", sel(0, Filter::In { col: Col::Field(3), values: vec![Value::Real(0.0), Value::Real(f64::NAN)] }, Vec::new(), Some(1), 0)),
        ("bad entity + bad limit", sel(99, Filter::All, Vec::new(), Some(u64::MAX), u64::MAX)),
        ("bad filter + bad order", sel(0, Filter::In { col: Col::Id, values: Vec::new() }, vec![(Col::Field(99), Dir::Asc)], Some(1), 0)),
    ];
    for (label, q) in invalid {
        let inv_res = assert_drift_pair(c, schema, &q, label);
        c.ok(inv_res.is_none(), &format!("invalid rejected [{}]", label));
    }

    // Example schema NOTE entity check as well (cross-schema sanity).
    let example = db_schema::example::schema();
    assert_drift_pair(
        c,
        &example,
        &sel(
            NOTE,
            Filter::And(vec![
                Filter::IsNull(Col::Field(6)),
                Filter::Cmp { col: Col::Field(2), op: CmpOp::Ge, value: Value::Int(3) },
            ]),
            vec![(Col::Field(6), Dir::Desc), (Col::Id, Dir::Asc)],
            Some(25),
            5,
        ),
        "example NOTE query",
    );
}

fn quoted_identifier_and_raw_translate_checks(c: &mut Checks) {
    // db_schema refuses any identifier with uppercase, leading digits, double quotes, spaces,
    // SQL punctuation, comments, $, empty, or > MAX_NAME_BYTES (48).
    let bad_names = [
        "",
        "Order",
        "0abc",
        "a\"b",
        "a;b",
        "a--b",
        "a b",
        "a$1",
        "a?1",
        "a'b",
        "a.b",
    ];
    for bad in bad_names {
        let e = EntityDef {
            name: s(bad),
            fields: vec![fdef("x", FieldType::Bool, true)],
            uniques: Vec::new(),
            checks: Vec::new(),
        };
        c.ok(Schema::new(vec![e]).is_err(), &format!("Schema refuses bad entity name {:?}", bad));
    }
    let too_long = "a".repeat(MAX_NAME_BYTES + 1);
    let e_long = EntityDef {
        name: too_long,
        fields: vec![fdef("x", FieldType::Bool, true)],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    c.ok(Schema::new(vec![e_long]).is_err(), "Schema refuses 49-byte entity name");

    // Raw `translate` scanner checks on quoted identifiers, literals, and rejected tokens.
    let raw_cases: Vec<(&str, Result<&str, TranslateError>)> = vec![
        ("\"ASC\" = ?1 AND \"DESC\" = ?2 AND \"LIMIT\" = ?3", Ok("\"ASC\" = $1 AND \"DESC\" = $2 AND \"LIMIT\" = $3")),
        ("\"a\"\"b\" = ?1", Ok("\"a\"\"b\" = $1")),
        ("\"1; -- $0\" = '0 1 ASC DESC LIMIT 5 /* */'", Ok("\"1; -- $0\" = '0 1 ASC DESC LIMIT 5 /* */'")),
        ("WHERE 1 AND 0", Ok("WHERE TRUE AND FALSE")),
        ("WHERE ?100", Ok("WHERE $100")),
        ("WHERE ?999", Ok("WHERE $999")),
        ("WHERE 01", Err(TranslateError::BareNumber)),
        ("WHERE 1_0", Err(TranslateError::BareNumber)),
        ("WHERE 1.5", Err(TranslateError::BareNumber)),
        ("LIMIT ?0", Err(TranslateError::BadLimit)),
        ("LIMIT ?1x", Err(TranslateError::BadLimit)),
        ("LIMIT?1", Err(TranslateError::BadLimit)),
        ("LIMIT  ?12", Ok("LIMIT NULLIF($12, -1)")),
        ("?01", Err(TranslateError::BadPlaceholder)),
        ("a\tb", Err(TranslateError::Forbidden)),
        ("a\rb", Err(TranslateError::Forbidden)),
        ("a/*b", Err(TranslateError::Forbidden)),
        ("a--b", Err(TranslateError::Forbidden)),
        ("\"a\"\"", Err(TranslateError::Unterminated)),
        ("'a''", Err(TranslateError::Unterminated)),
    ];
    for (input, want) in raw_cases {
        let got = translate(input);
        let ok = match (&got, &want) {
            (Ok(g), Ok(w)) => g == w,
            (Err(g), Err(w)) => g == w,
            _ => false,
        };
        c.ok(ok, &format!("raw translate {:?} -> {:?}", input, got.as_ref().map(|x| x.as_str()).map_err(|e| e.code())));
    }

    // Contrast check: `page::select` / `page::lookup` enforce `pg_name_ok` (reject `pg_*`)
    // whereas `select_text` / `render` accept `pg_*` field names (relying on `pgddl` at DDL time).
    let fields_ok = vec![s("tenant_id"), s("seq")];
    let fields_pg = vec![s("pg_tenant"), s("seq")];
    c.ok(
        matches!(page::select("app", "events", &fields_ok), Some(ref sql) if sql == "SELECT \"tenant_id\", \"seq\" FROM \"app\".\"events\" WHERE \"tenant_id\" = $1 AND \"seq\" > $2 ORDER BY \"seq\" ASC LIMIT $3"),
        "page::select emits schema-qualified $1..$3 SQL",
    );
    c.ok(page::select("pg_catalog", "events", &fields_ok).is_none(), "page::select refuses pg_* schema");
    c.ok(page::select("app", "pg_events", &fields_ok).is_none(), "page::select refuses pg_* table");
    c.ok(page::select("app", "events", &fields_pg).is_none(), "page::select refuses pg_* field");
    c.ok(page::lookup("app", "pg_events", &fields_ok).is_none(), "page::lookup refuses pg_* table");
    c.ok(page::select("app", "events", &[s("only_one")]).is_none(), "page::select refuses <2 fields");
    let too_many_fields: Vec<String> = (0..33).map(|i| format!("c{}", i)).collect();
    c.ok(page::select("app", "events", &too_many_fields).is_none(), "page::select refuses >32 fields");
}

pub fn offline_checks(c: &mut Checks) {
    let schema = drift_schema();
    generated_filter_tree_checks(c, &schema);
    exhaustive_matrix_checks(c, &schema);
    depth_boundary_checks(c, &schema);
    placeholder_count_checks(c, &schema);
    pagination_checks(c, &schema);
    invalid_input_checks(c, &schema);
    quoted_identifier_and_raw_translate_checks(c);
}
