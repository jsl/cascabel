//! Regression and differential tests for `db_postgres_wire::sql::select_text` and the live
//! `PgConn::query` Select routing path.
//!
//! Offline checks:
//! - Exact SQL emitted for default order, explicit `Col::Id` ASC/DESC, duplicate `Col::Id`
//!   ordering, mixed `Col::Field` + `Col::Id`, nullable/non-nullable fields (preserving
//!   `ASC NULLS FIRST` / `DESC NULLS LAST`), limits, offsets, quoted SQL-keyword identifiers,
//!   every `Filter` variant, parameter numbering/values, depth 32/33 boundary, and fail-closed
//!   validation of invalid columns appearing *after* `Col::Id`.
//! - Real wire-path check: a loopback fake server captures the `Parse` ('P') SQL sent by
//!   `PgConn::query`, proving `Select` routes through `select_text` while `Count` still uses
//!   `render` + `translate`.
//!
//! Live checks (against PostgreSQL 16):
//! - Executes a full matrix of ordering, tie-break, NULL vs "", Lt/Le/Gt/Ge, gap-id, filter,
//!   limit (including 1 and 0), offset, empty page, ReadTx/WriteTx, post-UPDATE heap relocation,
//!   and keyword-identifier queries through `PgConn::query` and compares ordered row identities
//!   (id + every field value) against both `MemBackend` and live old SQL
//!   (`translate(&render(...).sql)`) executed directly on PostgreSQL 16.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use db_postgres::PgBackend;
use db_postgres_wire::frame::{self, Auth, Split};
use db_postgres_wire::scram::client_first;
use db_postgres_wire::sql::{select_text, translate};
use db_postgres_wire::value::{decode_value, encode_param, param_type, OID_TEXT};
use db_query::{
    render, Backend, Col, Connection, DbError, Dir, Filter, OpenMode, Select, Statement, TxMode,
    MAX_FILTER_DEPTH,
};
use db_schema::example::TAG;
use db_schema::{CmpOp, EntityDef, FieldDef, FieldType, Schema, Value};
use db_sqlite::conformance::Checks;
use db_sqlite::MemBackend;

use super::{backend_msg, encoding, fake_config, finish, len_of, live_backend, port_range, read_frontend, read_n, s};

fn kw_schema() -> Schema {
    // All valid `is_identifier` names that are also PostgreSQL reserved keywords.
    let entity = EntityDef {
        name: s("order"),
        fields: vec![
            FieldDef {
                name: s("select"),
                ty: FieldType::Text { min_len: 0, max_len: 64 },
                nullable: true,
                default: None,
            },
            FieldDef {
                name: s("limit"),
                ty: FieldType::Int { min: -100, max: 100 },
                nullable: true,
                default: None,
            },
            FieldDef {
                name: s("desc"),
                ty: FieldType::Text { min_len: 0, max_len: 64 },
                nullable: false,
                default: None,
            },
            FieldDef {
                name: s("asc"),
                ty: FieldType::Int { min: -100, max: 100 },
                nullable: false,
                default: None,
            },
        ],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    match Schema::new(vec![entity]) {
        Ok(sc) => sc,
        Err(_) => Schema::empty(),
    }
}

fn sel(entity: usize, filter: Filter, order: Vec<(Col, Dir)>, limit: Option<u64>, offset: u64) -> Select {
    Select { entity, filter, order, limit, offset }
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

fn rows_eq(a: &[Vec<Value>], b: &[Vec<Value>]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    for (ra, rb) in a.iter().zip(b.iter()) {
        if ra.len() != rb.len() {
            return false;
        }
        for (va, vb) in ra.iter().zip(rb.iter()) {
            if !values_eq(va, vb) {
                return false;
            }
        }
    }
    true
}

fn params_eq(a: &[Value], b: &[Value]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b.iter()).all(|(x, y)| values_eq(x, y))
}

fn nested_not(depth: usize) -> Filter {
    let mut f = Filter::All;
    for _ in 0..depth {
        f = Filter::Not(Box::new(f));
    }
    f
}

fn sql_shape_checks(c: &mut Checks) {
    let schema = kw_schema();
    let prefix = "SELECT \"id\", \"select\", \"limit\", \"desc\", \"asc\" FROM \"order\" WHERE ";

    // Baseline-failing cases: no NULLS FIRST/LAST on "id", no duplicate "id" ASC.
    let cases: Vec<(&str, Select, String, Vec<Value>)> = vec![
        (
            "default order",
            sel(0, Filter::All, Vec::new(), Some(20), 0),
            format!("{}TRUE ORDER BY \"id\" ASC LIMIT NULLIF($1, -1) OFFSET $2", prefix),
            vec![Value::Int(20), Value::Int(0)],
        ),
        (
            "explicit id DESC",
            sel(0, Filter::All, vec![(Col::Id, Dir::Desc)], Some(20), 0),
            format!("{}TRUE ORDER BY \"id\" DESC LIMIT NULLIF($1, -1) OFFSET $2", prefix),
            vec![Value::Int(20), Value::Int(0)],
        ),
        (
            "explicit id ASC",
            sel(0, Filter::All, vec![(Col::Id, Dir::Asc)], Some(20), 5),
            format!("{}TRUE ORDER BY \"id\" ASC LIMIT NULLIF($1, -1) OFFSET $2", prefix),
            vec![Value::Int(20), Value::Int(5)],
        ),
        (
            "duplicate id DESC then id ASC",
            sel(0, Filter::All, vec![(Col::Id, Dir::Desc), (Col::Id, Dir::Asc)], Some(20), 0),
            format!("{}TRUE ORDER BY \"id\" DESC LIMIT NULLIF($1, -1) OFFSET $2", prefix),
            vec![Value::Int(20), Value::Int(0)],
        ),
        (
            "duplicate id ASC then id DESC",
            sel(0, Filter::All, vec![(Col::Id, Dir::Asc), (Col::Id, Dir::Desc)], None, 0),
            format!("{}TRUE ORDER BY \"id\" ASC LIMIT NULLIF($1, -1) OFFSET $2", prefix),
            vec![Value::Int(-1), Value::Int(0)],
        ),
        (
            "nullable field ASC keeps NULLS FIRST and adds id ASC",
            sel(0, Filter::All, vec![(Col::Field(0), Dir::Asc)], Some(10), 2),
            format!("{}TRUE ORDER BY \"select\" ASC NULLS FIRST, \"id\" ASC LIMIT NULLIF($1, -1) OFFSET $2", prefix),
            vec![Value::Int(10), Value::Int(2)],
        ),
        (
            "nullable field DESC keeps NULLS LAST and adds id ASC",
            sel(0, Filter::All, vec![(Col::Field(1), Dir::Desc)], Some(0), 0),
            format!("{}TRUE ORDER BY \"limit\" DESC NULLS LAST, \"id\" ASC LIMIT NULLIF($1, -1) OFFSET $2", prefix),
            vec![Value::Int(0), Value::Int(0)],
        ),
        (
            "non-nullable field DESC keeps NULLS LAST",
            sel(0, Filter::All, vec![(Col::Field(2), Dir::Desc)], Some(1), 999),
            format!("{}TRUE ORDER BY \"desc\" DESC NULLS LAST, \"id\" ASC LIMIT NULLIF($1, -1) OFFSET $2", prefix),
            vec![Value::Int(1), Value::Int(999)],
        ),
        (
            "mixed field DESC then id DESC",
            sel(0, Filter::All, vec![(Col::Field(0), Dir::Desc), (Col::Id, Dir::Desc)], Some(20), 0),
            format!("{}TRUE ORDER BY \"select\" DESC NULLS LAST, \"id\" DESC LIMIT NULLIF($1, -1) OFFSET $2", prefix),
            vec![Value::Int(20), Value::Int(0)],
        ),
        (
            "mixed field ASC then id ASC",
            sel(0, Filter::All, vec![(Col::Field(1), Dir::Asc), (Col::Id, Dir::Asc)], Some(20), 0),
            format!("{}TRUE ORDER BY \"limit\" ASC NULLS FIRST, \"id\" ASC LIMIT NULLIF($1, -1) OFFSET $2", prefix),
            vec![Value::Int(20), Value::Int(0)],
        ),
        (
            "mixed id DESC then field ASC truncates after unique id",
            sel(0, Filter::All, vec![(Col::Id, Dir::Desc), (Col::Field(0), Dir::Asc)], Some(20), 0),
            format!("{}TRUE ORDER BY \"id\" DESC LIMIT NULLIF($1, -1) OFFSET $2", prefix),
            vec![Value::Int(20), Value::Int(0)],
        ),
        (
            "mixed field1 DESC then field2 ASC",
            sel(0, Filter::All, vec![(Col::Field(1), Dir::Desc), (Col::Field(3), Dir::Asc)], Some(20), 0),
            format!("{}TRUE ORDER BY \"limit\" DESC NULLS LAST, \"asc\" ASC NULLS FIRST, \"id\" ASC LIMIT NULLIF($1, -1) OFFSET $2", prefix),
            vec![Value::Int(20), Value::Int(0)],
        ),
        (
            "empty And and empty Or",
            sel(
                0,
                Filter::And(vec![Filter::And(Vec::new()), Filter::Or(Vec::new())]),
                vec![(Col::Id, Dir::Desc)],
                Some(5),
                1,
            ),
            format!("{}(TRUE AND FALSE) ORDER BY \"id\" DESC LIMIT NULLIF($1, -1) OFFSET $2", prefix),
            vec![Value::Int(5), Value::Int(1)],
        ),
        (
            "cmp, in, is null, not null, not",
            sel(
                0,
                Filter::And(vec![
                    Filter::Cmp { col: Col::Id, op: CmpOp::Ge, value: Value::Int(2) },
                    Filter::In { col: Col::Field(1), values: vec![Value::Int(10), Value::Int(20)] },
                    Filter::IsNull(Col::Field(0)),
                    Filter::NotNull(Col::Field(2)),
                    Filter::Not(Box::new(Filter::Cmp { col: Col::Field(3), op: CmpOp::Ne, value: Value::Int(7) })),
                ]),
                vec![(Col::Field(0), Dir::Asc), (Col::Id, Dir::Desc)],
                None,
                3,
            ),
            format!(
                "{}((\"id\" >= $1) AND (\"limit\" IN ($2, $3)) AND (\"select\" IS NULL) AND (\"desc\" IS NOT NULL) AND (NOT (\"asc\" <> $4))) ORDER BY \"select\" ASC NULLS FIRST, \"id\" DESC LIMIT NULLIF($5, -1) OFFSET $6",
                prefix
            ),
            vec![Value::Int(2), Value::Int(10), Value::Int(20), Value::Int(7), Value::Int(-1), Value::Int(3)],
        ),
    ];

    for (label, query, want_sql, want_params) in cases {
        match select_text(&schema, &query) {
            Ok(got) => {
                c.ok(
                    got.sql == want_sql,
                    &format!("select_text sql [{}]: got {}", label, got.sql),
                );
                c.ok(
                    params_eq(&got.params, &want_params),
                    &format!("select_text params [{}]", label),
                );
            }
            Err(e) => c.fail(format!("select_text [{}]: unexpected err {}", label, db_query::describe(&e))),
        }
        // Parameter equivalence with db_query::render for every case.
        match (select_text(&schema, &query), render(&schema, &Statement::Select(query.clone()))) {
            (Ok(new_r), Ok(old_r)) => {
                c.ok(
                    params_eq(&new_r.params, &old_r.params),
                    &format!("select_text matches render params [{}]", label),
                );
                // When order has no Col::Id, new SQL equals translated old SQL except for the
                // trailing `"id" ASC` vs `"id" ASC NULLS FIRST`.
                let has_id = query.order.iter().any(|(col, _)| matches!(col, Col::Id));
                if !has_id {
                    match translate(&old_r.sql) {
                        Ok(old_pg) => {
                            let normalized = old_pg.replace("\"id\" ASC NULLS FIRST LIMIT", "\"id\" ASC LIMIT");
                            c.ok(
                                new_r.sql == normalized,
                                &format!("select_text matches translate(render) on non-id order [{}]", label),
                            );
                        }
                        Err(e) => c.fail(format!("translate(render) failed [{}]: {}", label, e.code())),
                    }
                }
            }
            _ => c.fail(format!("render/select_text parity [{}]", label)),
        }
    }

    // Fail-closed validation checks, including invalid field *after* Col::Id.
    let bad_after_id = sel(0, Filter::All, vec![(Col::Id, Dir::Desc), (Col::Field(999), Dir::Asc)], Some(10), 0);
    c.ok(
        matches!(select_text(&schema, &bad_after_id), Err(DbError::Misuse(_))),
        "select_text rejects out-of-range field after Col::Id",
    );
    let bad_entity = sel(99, Filter::All, Vec::new(), Some(1), 0);
    c.ok(
        matches!(select_text(&schema, &bad_entity), Err(DbError::Misuse(_))),
        "select_text rejects out-of-range entity",
    );
    let bad_limit = sel(0, Filter::All, Vec::new(), Some(u64::MAX), 0);
    c.ok(
        matches!(select_text(&schema, &bad_limit), Err(DbError::Misuse(_))),
        "select_text rejects limit above i64::MAX",
    );
    let bad_offset = sel(0, Filter::All, Vec::new(), Some(1), u64::MAX);
    c.ok(
        matches!(select_text(&schema, &bad_offset), Err(DbError::Misuse(_))),
        "select_text rejects offset above i64::MAX",
    );
    let bad_null_filter = sel(
        0,
        Filter::Cmp { col: Col::Field(0), op: CmpOp::Eq, value: Value::Null },
        Vec::new(),
        Some(1),
        0,
    );
    c.ok(
        matches!(select_text(&schema, &bad_null_filter), Err(DbError::Misuse(_))),
        "select_text rejects Null filter value",
    );
    let bad_empty_in = sel(
        0,
        Filter::In { col: Col::Field(1), values: Vec::new() },
        Vec::new(),
        Some(1),
        0,
    );
    c.ok(
        matches!(select_text(&schema, &bad_empty_in), Err(DbError::Misuse(_))),
        "select_text rejects empty Filter::In",
    );

    // Filter nesting depth boundary: 32 accepted, 33 rejected.
    let depth_ok = sel(0, nested_not(MAX_FILTER_DEPTH), vec![(Col::Id, Dir::Desc)], Some(1), 0);
    c.ok(
        select_text(&schema, &depth_ok).is_ok(),
        "select_text accepts filter depth MAX_FILTER_DEPTH (32)",
    );
    let depth_bad = sel(0, nested_not(MAX_FILTER_DEPTH + 1), vec![(Col::Id, Dir::Desc)], Some(1), 0);
    c.ok(
        matches!(select_text(&schema, &depth_bad), Err(DbError::Misuse(_))),
        "select_text rejects filter depth MAX_FILTER_DEPTH + 1 (33)",
    );
    // Empty junction at depth 32 accepted; non-empty junction at depth 32 rejected.
    let mut empty_j = Filter::And(Vec::new());
    for _ in 0..MAX_FILTER_DEPTH {
        empty_j = Filter::Not(Box::new(empty_j));
    }
    c.ok(
        select_text(&schema, &sel(0, empty_j, Vec::new(), Some(1), 0)).is_ok(),
        "select_text accepts empty And at depth 32",
    );
    let mut nonempty_j = Filter::And(vec![Filter::All]);
    for _ in 0..MAX_FILTER_DEPTH {
        nonempty_j = Filter::Not(Box::new(nonempty_j));
    }
    c.ok(
        matches!(select_text(&schema, &sel(0, nonempty_j, Vec::new(), Some(1), 0)), Err(DbError::Misuse(_))),
        "select_text rejects non-empty And child at depth 33",
    );
}

fn parse_sql_from_payload(body: &[u8]) -> Option<String> {
    // Parse ('P'): statement name C-string, then query C-string, then params.
    let mut i = 0;
    while i < body.len() && body[i] != 0 {
        i += 1;
    }
    if i >= body.len() {
        return None;
    }
    let start = i + 1;
    let mut end = start;
    while end < body.len() && body[end] != 0 {
        end += 1;
    }
    if end >= body.len() {
        return None;
    }
    String::from_utf8(body[start..end].to_vec()).ok()
}

fn capture_wire_sql_check(c: &mut Checks) {
    let (lo, hi) = port_range();
    let mut port: u16 = lo;
    let listener = loop {
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(l) => break l,
            Err(_) => {
                if port >= hi {
                    c.fail(s("wire capture: no free port in CASCABEL_PG_FAKE_PORTS"));
                    return;
                }
                port += 1;
            }
        }
    };
    let captured: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let cap_server = Arc::clone(&captured);
    let handle = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let head = match read_n(&mut stream, 4) {
                Some(h) => h,
                None => return,
            };
            let n = len_of(&head);
            if n < 8 || read_n(&mut stream, n - 4).is_none() {
                return;
            }
            let mut out = backend_msg(b'R', &[0, 0, 0, 0]);
            out.extend_from_slice(&encoding("UTF8"));
            let ready = backend_msg(b'Z', b"I");
            out.extend_from_slice(&ready);
            if stream.write_all(&out).is_err() {
                return;
            }
            loop {
                let mut executes = 0;
                loop {
                    match read_frontend(&mut stream) {
                        Some((b'P', body)) => {
                            if let Some(q) = parse_sql_from_payload(&body) {
                                if let Ok(mut guard) = cap_server.lock() {
                                    guard.push(q);
                                }
                            }
                        }
                        Some((b'E', _)) => executes += 1,
                        Some((b'S', _)) => break,
                        Some((b'X', _)) | None => return,
                        Some(_) => {}
                    }
                }
                let mut reply = Vec::new();
                for _ in 0..executes {
                    reply.extend_from_slice(&backend_msg(b'1', b""));
                    reply.extend_from_slice(&backend_msg(b'2', b""));
                    reply.extend_from_slice(&backend_msg(b'n', b""));
                    reply.extend_from_slice(&backend_msg(b'C', b"SELECT 0\0"));
                }
                reply.extend_from_slice(&ready);
                if stream.write_all(&reply).is_err() {
                    return;
                }
            }
        }
    });

    let schema = db_schema::example::schema();
    match PgBackend::new(fake_config(port, false)).and_then(|pg| pg.connect(OpenMode::ReadOnly)) {
        Ok(mut conn) => {
            let _ = conn.query(&schema, &Statement::Select(sel(TAG, Filter::All, vec![(Col::Id, Dir::Desc)], Some(20), 0)));
            let _ = conn.query(&schema, &Statement::Select(sel(TAG, Filter::All, Vec::new(), Some(20), 0)));
            let _ = conn.query(&schema, &Statement::Select(sel(TAG, Filter::All, vec![(Col::Field(0), Dir::Desc)], Some(20), 0)));
            let _ = conn.query(&schema, &Statement::Select(sel(TAG, Filter::All, vec![(Col::Id, Dir::Asc)], Some(20), 0)));
            let _ = conn.query(&schema, &Statement::Select(sel(TAG, Filter::All, vec![(Col::Id, Dir::Desc), (Col::Id, Dir::Asc)], Some(20), 0)));
            let _ = conn.query(&schema, &Statement::Count { entity: TAG, filter: Filter::All });
            drop(conn);
        }
        Err(e) => c.fail(format!("wire capture connect: {}", db_query::describe(&e))),
    }
    let _ = handle.join();

    let recorded = match captured.lock() {
        Ok(g) => g.clone(),
        Err(_) => Vec::new(),
    };
    let selects: Vec<&String> = recorded.iter().filter(|q| q.starts_with("SELECT \"id\"")).collect();
    let counts: Vec<&String> = recorded.iter().filter(|q| q.starts_with("SELECT COUNT(*)")).collect();
    c.ok(
        selects.len() == 5,
        &format!("wire capture saw 5 Select queries (got {})", selects.len()),
    );
    if selects.len() == 5 {
        c.ok(
            selects[0] == "SELECT \"id\", \"name\" FROM \"tag\" WHERE TRUE ORDER BY \"id\" DESC LIMIT NULLIF($1, -1) OFFSET $2",
            &format!("wire capture routed id DESC through select_text: {}", selects[0]),
        );
        c.ok(
            selects[1] == "SELECT \"id\", \"name\" FROM \"tag\" WHERE TRUE ORDER BY \"id\" ASC LIMIT NULLIF($1, -1) OFFSET $2",
            &format!("wire capture routed default order through select_text: {}", selects[1]),
        );
        c.ok(
            selects[2] == "SELECT \"id\", \"name\" FROM \"tag\" WHERE TRUE ORDER BY \"name\" DESC NULLS LAST, \"id\" ASC LIMIT NULLIF($1, -1) OFFSET $2",
            &format!("wire capture preserved NULLS LAST on field DESC: {}", selects[2]),
        );
        c.ok(
            selects[3] == "SELECT \"id\", \"name\" FROM \"tag\" WHERE TRUE ORDER BY \"id\" ASC LIMIT NULLIF($1, -1) OFFSET $2",
            &format!("wire capture routed id ASC through select_text: {}", selects[3]),
        );
        c.ok(
            selects[4] == "SELECT \"id\", \"name\" FROM \"tag\" WHERE TRUE ORDER BY \"id\" DESC LIMIT NULLIF($1, -1) OFFSET $2",
            &format!("wire capture routed [id DESC, id ASC] through select_text: {}", selects[4]),
        );
    }
    c.ok(
        counts.len() == 1 && counts[0] == "SELECT COUNT(*) FROM \"tag\" WHERE TRUE",
        &format!("wire capture kept Count on render+translate: {:?}", counts),
    );
}

pub fn offline_checks(c: &mut Checks) {
    sql_shape_checks(c);
    capture_wire_sql_check(c);
}

// Minimal test-only PG v3 client to run the translated old SQL (`translate(&render(...).sql)`)
// directly against PostgreSQL 16 without adding any SQL-accepting API to `db_postgres`.
struct OldSqlClient {
    stream: TcpStream,
    buf: Vec<u8>,
}

impl OldSqlClient {
    fn connect(schema_name: &str) -> Result<OldSqlClient, String> {
        let get = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let host = get("CASCABEL_PG_HOST").ok_or_else(|| s("missing CASCABEL_PG_HOST"))?;
        let port: u16 = get("CASCABEL_PG_PORT")
            .ok_or_else(|| s("missing CASCABEL_PG_PORT"))?
            .parse()
            .map_err(|_| s("invalid CASCABEL_PG_PORT"))?;
        let user = get("CASCABEL_PG_USER").ok_or_else(|| s("missing CASCABEL_PG_USER"))?;
        let database = get("CASCABEL_PG_DATABASE").ok_or_else(|| s("missing CASCABEL_PG_DATABASE"))?;
        let password = get("CASCABEL_PG_PASSWORD");

        let stream = TcpStream::connect((host.as_str(), port))
            .map_err(|e| format!("connect {}:{}: {}", host, port, e))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let mut client = OldSqlClient { stream, buf: Vec::new() };

        let startup = frame::startup(&[
            (s("user"), user),
            (s("database"), database),
            (s("client_encoding"), s("UTF8")),
        ])
        .map_err(|e| format!("startup frame: {}", e.code()))?;
        client.send(&startup)?;

        let mut scram_client = None;
        let mut scram_verifier = None;
        let mut verified = false;
        let mut cleartext_sent = false;
        let mut authed = false;
        loop {
            let (tag, body) = client.recv()?;
            match tag {
                b'R' => match frame::decode_auth(&body).ok_or_else(|| s("bad auth frame"))? {
                    Auth::Ok => {
                        if password.is_some() && !verified && !cleartext_sent {
                            return Err(s("server accepted without verifying password"));
                        }
                        authed = true;
                    }
                    Auth::Cleartext => {
                        let pw = password.as_deref().ok_or_else(|| s("cleartext requested without password"))?;
                        let msg = frame::password(pw.as_bytes()).map_err(|e| format!("password frame: {}", e.code()))?;
                        client.send(&msg)?;
                        cleartext_sent = true;
                    }
                    Auth::Sasl(mechs) => {
                        if !mechs.iter().any(|m| m.as_slice() == b"SCRAM-SHA-256") {
                            return Err(s("server did not offer SCRAM-SHA-256"));
                        }
                        if password.is_none() {
                            return Err(s("SASL requested without password"));
                        }
                        let mut raw = [0u8; 18];
                        cascabel_crypto::random::fill(&mut raw).map_err(|_| s("no OS randomness"))?;
                        let nonce = cascabel_crypto::base64_encode(&raw);
                        let (sc, first) = client_first(b"", &nonce).map_err(|e| format!("scram first: {}", e.code()))?;
                        scram_client = Some(sc);
                        let msg = frame::sasl_initial(b"SCRAM-SHA-256", &first)
                            .map_err(|e| format!("sasl_initial: {}", e.code()))?;
                        client.send(&msg)?;
                    }
                    Auth::SaslContinue(data) => {
                        let sc = scram_client.take().ok_or_else(|| s("unexpected SASL continue"))?;
                        let pw = password.as_deref().ok_or_else(|| s("missing password"))?;
                        let (ver, fin) = sc.client_final(&data, pw.as_bytes())
                            .map_err(|e| format!("scram final: {}", e.code()))?;
                        scram_verifier = Some(ver);
                        let msg = frame::sasl_response(&fin).map_err(|e| format!("sasl_response: {}", e.code()))?;
                        client.send(&msg)?;
                    }
                    Auth::SaslFinal(data) => {
                        let ver = scram_verifier.take().ok_or_else(|| s("unexpected SASL final"))?;
                        ver.verify(&data).map_err(|e| format!("scram verify: {}", e.code()))?;
                        verified = true;
                    }
                    Auth::Md5 => return Err(s("unsupported MD5 auth")),
                    Auth::Other(code) => return Err(format!("unsupported auth {}", code)),
                },
                b'E' => {
                    let msg = frame::decode_error(&body)
                        .map(|f| format!("{}: {}", f.code, f.message))
                        .unwrap_or_else(|| s("malformed error"));
                    return Err(format!("startup error: {}", msg));
                }
                b'Z' => {
                    if !authed {
                        return Err(s("ready before auth ok"));
                    }
                    break;
                }
                _ => {}
            }
        }

        let quoted_schema = format!("\"{}\"", schema_name);
        client.query_sql(
            "SELECT pg_catalog.set_config('search_path', $1, false)",
            &[Value::Text(quoted_schema)],
            &[OID_TEXT],
        )?;
        Ok(client)
    }

    fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.stream.write_all(bytes).map_err(|e| format!("write: {}", e))
    }

    fn recv(&mut self) -> Result<(u8, Vec<u8>), String> {
        loop {
            match frame::split(&self.buf, 16 * 1024 * 1024) {
                Split::Frame { tag, start, end } => {
                    let body = self.buf[start..end].to_vec();
                    self.buf.drain(..end);
                    return Ok((tag, body));
                }
                Split::TooLarge => return Err(s("message too large")),
                Split::Bad => return Err(s("bad message length")),
                Split::Need => {}
            }
            let mut chunk = [0u8; 16384];
            let n = self.stream.read(&mut chunk).map_err(|e| format!("read: {}", e))?;
            if n == 0 {
                return Err(s("unexpected EOF"));
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }

    fn query_sql(&mut self, sql: &str, params: &[Value], types: &[u32]) -> Result<Vec<Vec<Value>>, String> {
        let encoded: Vec<Option<Vec<u8>>> = params.iter().map(encode_param).collect();
        let mut out = Vec::new();
        out.extend_from_slice(&frame::parse(sql, types).map_err(|e| format!("parse: {}", e.code()))?);
        out.extend_from_slice(&frame::bind(&encoded).map_err(|e| format!("bind: {}", e.code()))?);
        out.extend_from_slice(&frame::describe_portal());
        out.extend_from_slice(&frame::execute());
        out.extend_from_slice(&frame::sync());
        self.send(&out)?;

        let mut cols = Vec::new();
        let mut rows = Vec::new();
        let mut err: Option<String> = None;
        loop {
            let (tag, body) = self.recv()?;
            match tag {
                b'T' => {
                    cols = frame::decode_row_description(&body).ok_or_else(|| s("bad RowDescription"))?;
                }
                b'D' => {
                    let cells = frame::decode_data_row(&body).ok_or_else(|| s("bad DataRow"))?;
                    if cells.len() != cols.len() {
                        return Err(s("column count mismatch"));
                    }
                    let mut row = Vec::with_capacity(cells.len());
                    for (col, cell) in cols.iter().zip(cells.iter()) {
                        let v = decode_value(col.type_oid, cell)
                            .map_err(|e| format!("decode oid {}: {}", col.type_oid, e))?;
                        row.push(v);
                    }
                    rows.push(row);
                }
                b'E' => {
                    err = Some(
                        frame::decode_error(&body)
                            .map(|f| format!("{}: {}", f.code, f.message))
                            .unwrap_or_else(|| s("malformed query error")),
                    );
                }
                b'Z' => break,
                _ => {}
            }
        }
        match err {
            Some(e) => Err(e),
            None => Ok(rows),
        }
    }
}

impl Drop for OldSqlClient {
    fn drop(&mut self) {
        let _ = self.stream.write_all(&frame::terminate());
    }
}

fn check_select_triple(
    c: &mut Checks,
    schema: &Schema,
    mc: &mut db_sqlite::MemConn,
    pc: &mut db_postgres::PgConn,
    old_pg: &mut OldSqlClient,
    label: &str,
    q: &Select,
) {
    let st = Statement::Select(q.clone());
    let (mr, pr) = match (mc.query(schema, &st), pc.query(schema, &st)) {
        (Ok(m), Ok(p)) => (m, p),
        (m, p) => {
            c.fail(format!(
                "live select_order query error [{}]: mem={:?} pg={:?}",
                label,
                m.err().map(|e| db_query::describe(&e)),
                p.err().map(|e| db_query::describe(&e)),
            ));
            return;
        }
    };
    c.ok(
        rows_eq(&mr, &pr),
        &format!("live select_order mem==pg [{}] (mem={} pg={})", label, mr.len(), pr.len()),
    );
    // Run the old translated SQL (`translate(&render(...).sql)`) directly on PostgreSQL 16.
    let rendered = match render(schema, &st) {
        Ok(r) => r,
        Err(e) => {
            c.fail(format!("live select_order render [{}]: {}", label, db_query::describe(&e)));
            return;
        }
    };
    let old_sql = match translate(&rendered.sql) {
        Ok(sql) => sql,
        Err(e) => {
            c.fail(format!("live select_order translate [{}]: {}", label, e.code()));
            return;
        }
    };
    let types: Vec<u32> = rendered.params.iter().map(|v| param_type(v, 0)).collect();
    match old_pg.query_sql(&old_sql, &rendered.params, &types) {
        Ok(or) => {
            c.ok(
                rows_eq(&or, &pr),
                &format!("live select_order old_sql==new_sql [{}] (old={} new={})", label, or.len(), pr.len()),
            );
        }
        Err(e) => c.fail(format!("live select_order old_sql error [{}]: {}", label, e)),
    }
}

pub fn live_checks(c: &mut Checks) {
    let pg = match live_backend("selord", 500) {
        Some(p) => p,
        None => {
            c.fail(s("live select_order: backend"));
            return;
        }
    };
    let mem = MemBackend::new();
    let schema = kw_schema();

    let (mut mc, mut pc) = match (mem.connect(OpenMode::ReadWrite), pg.connect(OpenMode::ReadWrite)) {
        (Ok(m), Ok(p)) => (m, p),
        _ => {
            c.fail(s("live select_order: connect"));
            finish(c, &pg, "select_order");
            return;
        }
    };
    if mc.execute(&schema, &Statement::CreateTable { entity: 0 }).is_err()
        || pc.execute(&schema, &Statement::CreateTable { entity: 0 }).is_err()
    {
        c.fail(s("live select_order: CreateTable"));
        finish(c, &pg, "select_order");
        return;
    }

    let mut old_pg = match OldSqlClient::connect(pg.schema()) {
        Ok(cli) => cli,
        Err(e) => {
            c.fail(format!("live select_order: old_sql connect: {}", e));
            drop(pc);
            drop(mc);
            finish(c, &pg, "select_order");
            return;
        }
    };

    // Seed rows with NULLs, empty string "", ties on nullable & non-nullable fields, negative/positive ints.
    let rows_to_insert: Vec<Vec<Value>> = vec![
        vec![Value::Null, Value::Int(10), Value::Text(s("b")), Value::Int(2)],
        vec![Value::Text(s("alpha")), Value::Null, Value::Text(s("a")), Value::Int(1)],
        vec![Value::Text(s("alpha")), Value::Int(10), Value::Text(s("b")), Value::Int(3)],
        vec![Value::Null, Value::Null, Value::Text(s("a")), Value::Int(2)],
        vec![Value::Text(s("beta")), Value::Int(-5), Value::Text(s("c")), Value::Int(1)],
        vec![Value::Text(s("alpha")), Value::Int(10), Value::Text(s("a")), Value::Int(1)],
        vec![Value::Text(s("gamma")), Value::Int(0), Value::Text(s("b")), Value::Int(3)],
        vec![Value::Null, Value::Int(10), Value::Text(s("c")), Value::Int(2)],
        vec![Value::Text(s("")), Value::Int(0), Value::Text(s("")), Value::Int(2)],
        vec![Value::Text(s("")), Value::Null, Value::Text(s("a")), Value::Int(3)],
    ];
    for r in &rows_to_insert {
        if mc.execute(&schema, &Statement::Insert { entity: 0, values: r.clone() }).is_err()
            || pc.execute(&schema, &Statement::Insert { entity: 0, values: r.clone() }).is_err()
        {
            c.fail(s("live select_order: Insert"));
            drop(old_pg);
            drop(pc);
            drop(mc);
            finish(c, &pg, "select_order");
            return;
        }
    }
    // Delete row 3 so IDs have a gap (1,2,4,5,6,7,8,9,10).
    let del = Statement::Delete {
        entity: 0,
        filter: Filter::Cmp { col: Col::Id, op: CmpOp::Eq, value: Value::Int(3) },
    };
    if mc.execute(&schema, &del).is_err() || pc.execute(&schema, &del).is_err() {
        c.fail(s("live select_order: Delete gap"));
        drop(old_pg);
        drop(pc);
        drop(mc);
        finish(c, &pg, "select_order");
        return;
    }

    let matrix: Vec<(&str, Select)> = vec![
        ("default", sel(0, Filter::All, Vec::new(), None, 0)),
        ("default lim1 off0", sel(0, Filter::All, Vec::new(), Some(1), 0)),
        ("default lim3 off0", sel(0, Filter::All, Vec::new(), Some(3), 0)),
        ("default lim3 off2", sel(0, Filter::All, Vec::new(), Some(3), 2)),
        ("default lim0 off0", sel(0, Filter::All, Vec::new(), Some(0), 0)),
        ("default past end", sel(0, Filter::All, Vec::new(), Some(5), 100)),
        ("id ASC", sel(0, Filter::All, vec![(Col::Id, Dir::Asc)], None, 0)),
        ("id ASC lim1 off0", sel(0, Filter::All, vec![(Col::Id, Dir::Asc)], Some(1), 0)),
        ("id DESC", sel(0, Filter::All, vec![(Col::Id, Dir::Desc)], None, 0)),
        ("id DESC lim1 off0", sel(0, Filter::All, vec![(Col::Id, Dir::Desc)], Some(1), 0)),
        ("id DESC lim3 off1", sel(0, Filter::All, vec![(Col::Id, Dir::Desc)], Some(3), 1)),
        ("id DESC past end", sel(0, Filter::All, vec![(Col::Id, Dir::Desc)], Some(5), 50)),
        ("dup id DESC, ASC", sel(0, Filter::All, vec![(Col::Id, Dir::Desc), (Col::Id, Dir::Asc)], None, 0)),
        ("dup id ASC, DESC", sel(0, Filter::All, vec![(Col::Id, Dir::Asc), (Col::Id, Dir::Desc)], None, 0)),
        ("id DESC then field ASC", sel(0, Filter::All, vec![(Col::Id, Dir::Desc), (Col::Field(0), Dir::Asc)], None, 0)),
        ("nullable text '' vs NULL ASC (NULLS FIRST)", sel(0, Filter::All, vec![(Col::Field(0), Dir::Asc)], None, 0)),
        ("nullable text '' vs NULL DESC (NULLS LAST)", sel(0, Filter::All, vec![(Col::Field(0), Dir::Desc)], None, 0)),
        ("nullable text DESC lim1 off0", sel(0, Filter::All, vec![(Col::Field(0), Dir::Desc)], Some(1), 0)),
        ("nullable int ASC (NULLS FIRST)", sel(0, Filter::All, vec![(Col::Field(1), Dir::Asc)], None, 0)),
        ("nullable int DESC (NULLS LAST)", sel(0, Filter::All, vec![(Col::Field(1), Dir::Desc)], None, 0)),
        ("non-null text ties ASC (incl '')", sel(0, Filter::All, vec![(Col::Field(2), Dir::Asc)], None, 0)),
        ("non-null text ties DESC (incl '')", sel(0, Filter::All, vec![(Col::Field(2), Dir::Desc)], None, 0)),
        ("mixed field DESC, id DESC", sel(0, Filter::All, vec![(Col::Field(0), Dir::Desc), (Col::Id, Dir::Desc)], None, 0)),
        ("mixed field ASC, id DESC", sel(0, Filter::All, vec![(Col::Field(1), Dir::Asc), (Col::Id, Dir::Desc)], None, 0)),
        ("mixed field1 DESC, field2 ASC", sel(0, Filter::All, vec![(Col::Field(2), Dir::Desc), (Col::Field(3), Dir::Asc)], None, 0)),
        ("cmp Lt id", sel(0, Filter::Cmp { col: Col::Id, op: CmpOp::Lt, value: Value::Int(6) }, vec![(Col::Id, Dir::Desc)], None, 0)),
        ("cmp Le id", sel(0, Filter::Cmp { col: Col::Id, op: CmpOp::Le, value: Value::Int(6) }, vec![(Col::Id, Dir::Asc)], None, 0)),
        ("cmp Gt id", sel(0, Filter::Cmp { col: Col::Id, op: CmpOp::Gt, value: Value::Int(5) }, vec![(Col::Id, Dir::Asc)], None, 0)),
        ("cmp Ge id", sel(0, Filter::Cmp { col: Col::Id, op: CmpOp::Ge, value: Value::Int(5) }, vec![(Col::Id, Dir::Desc)], None, 0)),
        ("cmp Lt/Gt nullable int", sel(0, Filter::And(vec![
            Filter::Cmp { col: Col::Field(1), op: CmpOp::Gt, value: Value::Int(-5) },
            Filter::Cmp { col: Col::Field(1), op: CmpOp::Le, value: Value::Int(10) },
        ]), vec![(Col::Field(1), Dir::Asc), (Col::Id, Dir::Desc)], None, 0)),
        ("cmp Eq empty text", sel(0, Filter::Cmp { col: Col::Field(0), op: CmpOp::Eq, value: Value::Text(s("")) }, vec![(Col::Id, Dir::Desc)], None, 0)),
        (
            "filter AND/IN/IS NULL/NOT NULL/NOT",
            sel(
                0,
                Filter::And(vec![
                    Filter::Or(vec![Filter::IsNull(Col::Field(0)), Filter::In { col: Col::Field(2), values: vec![Value::Text(s("a")), Value::Text(s("b"))] }]),
                    Filter::Not(Box::new(Filter::Cmp { col: Col::Field(3), op: CmpOp::Eq, value: Value::Int(3) })),
                ]),
                vec![(Col::Id, Dir::Desc)],
                Some(4),
                0,
            ),
        ),
        ("filter empty And", sel(0, Filter::And(Vec::new()), vec![(Col::Id, Dir::Desc)], Some(2), 1)),
        ("filter empty Or", sel(0, Filter::Or(Vec::new()), vec![(Col::Id, Dir::Desc)], Some(5), 0)),
        ("depth 32 filter", sel(0, nested_not(MAX_FILTER_DEPTH), vec![(Col::Id, Dir::Desc)], Some(3), 0)),
    ];

    for (label, q) in &matrix {
        check_select_triple(c, &schema, &mut mc, &mut pc, &mut old_pg, label, q);
    }

    // Select inside ReadTx and WriteTx.
    let tx_queries: Vec<(&str, Select)> = vec![
        ("id DESC lim3", sel(0, Filter::All, vec![(Col::Id, Dir::Desc)], Some(3), 1)),
        ("nullable text ASC", sel(0, Filter::All, vec![(Col::Field(0), Dir::Asc)], None, 0)),
    ];
    match (mc.begin(TxMode::Read), pc.begin(TxMode::Read)) {
        (Ok(()), Ok(())) => {
            for (label, q) in &tx_queries {
                check_select_triple(c, &schema, &mut mc, &mut pc, &mut old_pg, &format!("ReadTx {}", label), q);
            }
            c.ok(mc.commit().is_ok() && pc.commit().is_ok(), "live select_order: ReadTx commit");
        }
        _ => c.fail(s("live select_order: ReadTx begin")),
    }
    match (mc.begin(TxMode::Write), pc.begin(TxMode::Write)) {
        (Ok(()), Ok(())) => {
            for (label, q) in &tx_queries {
                check_select_triple(c, &schema, &mut mc, &mut pc, &mut old_pg, &format!("WriteTx {}", label), q);
            }
            c.ok(mc.rollback().is_ok() && pc.rollback().is_ok(), "live select_order: WriteTx rollback");
        }
        _ => c.fail(s("live select_order: WriteTx begin")),
    }

    // Ordering stability after UPDATE relocates a heap tuple in PostgreSQL (MVCC).
    let upd = Statement::Update {
        entity: 0,
        id: 2,
        values: vec![Value::Text(s("zeta")), Value::Int(50), Value::Text(s("z")), Value::Int(9)],
    };
    if mc.execute(&schema, &upd).is_ok() && pc.execute(&schema, &upd).is_ok() {
        let post_upd: Vec<(&str, Select)> = vec![
            ("post-UPDATE id ASC", sel(0, Filter::All, vec![(Col::Id, Dir::Asc)], None, 0)),
            ("post-UPDATE id DESC", sel(0, Filter::All, vec![(Col::Id, Dir::Desc)], None, 0)),
            ("post-UPDATE id DESC lim4 off0", sel(0, Filter::All, vec![(Col::Id, Dir::Desc)], Some(4), 0)),
            ("post-UPDATE nullable text DESC", sel(0, Filter::All, vec![(Col::Field(0), Dir::Desc)], None, 0)),
            ("post-UPDATE nullable text ASC", sel(0, Filter::All, vec![(Col::Field(0), Dir::Asc)], None, 0)),
        ];
        for (label, q) in &post_upd {
            check_select_triple(c, &schema, &mut mc, &mut pc, &mut old_pg, label, q);
        }
    } else {
        c.fail(s("live select_order: UPDATE heap relocation"));
    }

    drop(old_pg);
    drop(pc);
    drop(mc);
    finish(c, &pg, "select_order");
}
