//! Self-check of db_postgres_wire and db_postgres (Rust dialect; built as `pg_check`).
//!
//! Offline, always: wire codec round trips and refusals, value codecs, the RFC 7677
//! SCRAM-SHA-256 test vector, planted-bug probes (a tampered server signature, a nonce that does
//! not extend ours, too few iterations, a forged SQL text, an over-long name ...), the SQL
//! translation table, the Postgres DDL renderer, the error mapping, and the configuration
//! policy (non-loopback hosts refused without TLS), and TLS negotiation against fake servers
//! (`N` refused unless plaintext was explicitly allowed, a garbage answer refused, the
//! configured server name handed to the TLS layer, a stream not reporting itself encrypted
//! refused). The real TLS handshake (certificate and name verification) is checked by
//! `pg_tls_check` (tests/tls_check.rs), which links rustls.
//!
//! Fake servers listen on 127.0.0.1, ports from CASCABEL_PG_FAKE_PORTS (default 4850-4859).
//!
//! Live, when CASCABEL_PG_HOST, CASCABEL_PG_PORT, CASCABEL_PG_USER, CASCABEL_PG_DATABASE (and
//! CASCABEL_PG_PASSWORD) are set: the shared suites of db_sqlite::conformance, unchanged —
//! `conformance_counted`, `differential` (MemBackend against PostgreSQL) and `stress` — each
//! in a schema of its own that is dropped afterwards, plus a wrong-password probe.
//! `--offline` skips the live part even when the variables are set.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use db_postgres::{Password, PgBackend, PgConfig};
use db_postgres_wire::frame::{self, Auth, ErrorFields, Split, SslAnswer};
use db_postgres_wire::pgddl::{ddl_texts, insert_text, lock_key, pg_name_ok, pk_name, seq_name, Catalog};
use db_postgres_wire::scram::{client_first, ScramError};
use db_postgres_wire::sql::{translate, TranslateError};
use db_postgres_wire::value::{bits_i64, decode_value, encode_param, i64_bits, OID_BYTEA, OID_FLOAT8, OID_INT4, OID_INT8, OID_TEXT};
use db_postgres_wire::errmap::map_error;
use db_query::{render, Backend, Col, ConstraintKind, Connection, DbError, Dir, Filter, OpenMode, Select, Statement};
use db_schema::example::{NOTE, NOTE_TAG, TAG};
use db_schema::{CmpOp, EntityDef, FieldDef, FieldType, Schema, UniqueDef, Value};
use db_sqlite::conformance::{conformance_counted, differential, stress, Checks};
use db_sqlite::MemBackend;

mod commit_proxy;
mod evolve_checks;
mod jsonb_append;
mod row_change;
mod cleanup_race;
mod page;
mod pool_checks;
mod render_drift;
mod rollback;
mod select_order;
mod session_reset;
mod undo;

fn s(t: &str) -> String {
    t.to_string()
}

// ---- wire framing -------------------------------------------------------------------------------

fn wire_checks(c: &mut Checks) {
    let startup = frame::startup(&[(s("user"), s("u")), (s("database"), s("d"))]);
    // length = 4 + 4 + "user\0u\0" (7) + "database\0d\0" (11) + 1 = 27
    let want: Vec<u8> = vec![0, 0, 0, 27, 0, 3, 0, 0, b'u', b's', b'e', b'r', 0, b'u', 0, b'd', b'a', b't', b'a', b'b', b'a', b's', b'e', 0, b'd', 0, 0];
    c.ok(matches!(&startup, Ok(b) if *b == want), "startup message bytes");
    c.ok(frame::startup(&[(s("us\u{0}er"), s("u"))]).is_err(), "startup refuses a NUL inside a name");
    c.ok(frame::sync() == vec![b'S', 0, 0, 0, 4], "sync bytes");
    c.ok(frame::execute() == vec![b'E', 0, 0, 0, 9, 0, 0, 0, 0, 0], "execute bytes");
    c.ok(frame::describe_portal() == vec![b'D', 0, 0, 0, 6, b'P', 0], "describe portal bytes");
    let parse = frame::parse("SELECT $1", &[20]);
    c.ok(matches!(&parse, Ok(b) if *b == vec![b'P', 0, 0, 0, 21, 0, b'S', b'E', b'L', b'E', b'C', b'T', b' ', b'$', b'1', 0, 0, 1, 0, 0, 0, 20]), "parse bytes");
    let bind = frame::bind(&[Some(vec![1, 2]), None]);
    let want_bind: Vec<u8> = vec![b'B', 0, 0, 0, 26, 0, 0, 0, 1, 0, 1, 0, 2, 0, 0, 0, 2, 1, 2, 255, 255, 255, 255, 0, 1, 0, 1];
    c.ok(matches!(&bind, Ok(b) if *b == want_bind), "bind bytes (binary params, NULL, binary results)");
    c.ok(frame::query("BEGIN\u{0}").is_err(), "query refuses a NUL");

    // split: need, frame, too large, bad.
    c.ok(frame::split(&[b'Z', 0, 0], 100) == Split::Need, "split: a partial header needs more");
    c.ok(frame::split(&[b'Z', 0, 0, 0, 5], 100) == Split::Need, "split: a partial body needs more");
    c.ok(frame::split(&[b'Z', 0, 0, 0, 5, b'I', b'X'], 100) == Split::Frame { tag: b'Z', start: 5, end: 6 }, "split: one whole message");
    c.ok(frame::split(&[b'D', 0, 0, 1, 0], 100) == Split::TooLarge, "split: refuses a body above the bound before reading it");
    c.ok(frame::split(&[b'D', 255, 255, 255, 255], 1 << 20) == Split::TooLarge, "split: refuses a 4 GiB length");
    c.ok(frame::split(&[b'D', 0, 0, 0, 154], 100) == Split::TooLarge, "split: refuses a body of 150 bytes over a bound of 100");
    c.ok(frame::split(&[b'D', 0, 0, 0, 104], 100) == Split::Need, "split: a body exactly at the bound is read");
    c.ok(frame::split(&[b'D', 0, 0, 0, 3], 100) == Split::Bad, "split: refuses a length below 4");

    // decoders
    c.ok(matches!(frame::decode_auth(&[0, 0, 0, 0]), Some(Auth::Ok)), "auth ok");
    c.ok(matches!(frame::decode_auth(&[0, 0, 0, 5, 1, 2, 3, 4]), Some(Auth::Md5)), "auth md5 recognised (and refused by the shell)");
    let mut sasl = vec![0, 0, 0, 10];
    sasl.extend_from_slice(b"SCRAM-SHA-256-PLUS\0SCRAM-SHA-256\0\0");
    c.ok(matches!(frame::decode_auth(&sasl), Some(Auth::Sasl(m)) if m.len() == 2 && m[1] == b"SCRAM-SHA-256".to_vec()), "auth SASL mechanisms");
    c.ok(frame::decode_auth(&[0, 0, 0, 10, b'x']).is_none(), "auth SASL without terminator refused");
    c.ok(frame::decode_auth(&[0, 0]).is_none(), "auth too short refused");
    c.ok(frame::decode_ready(b"I") == Some(b'I') && frame::decode_ready(b"Q").is_none() && frame::decode_ready(b"").is_none(), "ready-for-query status");
    // RowDescription: 1 column "id", int8, binary.
    let mut rd = vec![0, 1];
    rd.extend_from_slice(b"id\0");
    rd.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 20, 0, 8, 255, 255, 255, 255, 0, 1]);
    c.ok(matches!(frame::decode_row_description(&rd), Some(cols) if cols.len() == 1 && cols[0].type_oid == 20 && cols[0].format == 1), "row description");
    let mut rd_short = rd.clone();
    rd_short.pop();
    c.ok(frame::decode_row_description(&rd_short).is_none(), "truncated row description refused");
    let dr = vec![0, 2, 0, 0, 0, 2, 7, 8, 255, 255, 255, 255];
    c.ok(matches!(frame::decode_data_row(&dr), Some(cells) if cells.len() == 2 && cells[0] == Some(vec![7, 8]) && cells[1].is_none()), "data row with a NULL");
    c.ok(frame::decode_data_row(&[0, 1, 0, 0, 0, 9, 1]).is_none(), "data row whose cell runs past the end refused");
    c.ok(frame::decode_data_row(&[0, 1, 0, 0, 0, 1, 1, 9]).is_none(), "data row with trailing bytes refused");
    c.ok(frame::tag_changed(b"INSERT 0 1\0") == Some(1), "tag INSERT 0 1");
    c.ok(frame::tag_changed(b"UPDATE 12\0") == Some(12), "tag UPDATE 12");
    c.ok(frame::tag_changed(b"DELETE 0\0") == Some(0), "tag DELETE 0");
    c.ok(frame::tag_changed(b"CREATE TABLE\0") == Some(0), "tag CREATE TABLE counts nothing");
    c.ok(frame::tag_changed(b"DELETE x\0").is_none(), "tag with a bad count refused");
    c.ok(frame::tag_changed(b"DELETE 99999999999999999999\0").is_none(), "tag count above u64 refused");
    c.ok(frame::tag_changed(b"DELETE 1").is_none(), "tag without NUL refused");
    let mut er: Vec<u8> = Vec::new();
    for (k, v) in [(b'S', "ERROR"), (b'C', "23505"), (b'M', "dup"), (b'n', "uq_tag_name"), (b't', "tag"), (b'c', "name"), (b'X', "ignored")] {
        er.push(k);
        er.extend_from_slice(v.as_bytes());
        er.push(0);
    }
    er.push(0);
    match frame::decode_error(&er) {
        Some(f) => c.ok(f.code == "23505" && f.constraint == "uq_tag_name" && f.table == "tag" && f.column == "name" && f.message == "dup", "error fields"),
        None => c.fail(s("error fields: not decoded")),
    }
    c.ok(frame::decode_error(&er[..er.len() - 1]).is_none(), "error response without its final NUL refused");
    c.ok(frame::decode_error(b"Mmsg\0\0").is_none(), "error response without SQLSTATE refused");
    c.ok(frame::decode_parameter_status(b"client_encoding\0UTF8\0").map(|(n, v)| n == b"client_encoding".to_vec() && v == b"UTF8".to_vec()) == Some(true), "parameter status");
}

// ---- values -------------------------------------------------------------------------------------

fn value_checks(c: &mut Checks) {
    for i in [0i64, 1, -1, 255, -256, i64::MAX, i64::MIN, 1234567890123] {
        c.ok(bits_i64(i64_bits(i)) == i, &format!("i64 bits round trip {}", i));
        let enc = encode_param(&Value::Int(i));
        let dec = decode_value(OID_INT8, &enc);
        c.ok(matches!(dec, Ok(Value::Int(j)) if j == i), &format!("int8 round trip {}", i));
    }
    c.ok(i64_bits(-1) == u64::MAX && i64_bits(i64::MIN) == 1u64 << 63, "two's complement bits");
    c.ok(encode_param(&Value::Int(1)) == Some(vec![0, 0, 0, 0, 0, 0, 0, 1]), "int8 is big-endian");
    for x in [0.0f64, -0.0, 1.5, -2.25, f64::MAX, f64::MIN_POSITIVE, f64::INFINITY, f64::NEG_INFINITY] {
        let dec = decode_value(OID_FLOAT8, &encode_param(&Value::Real(x)));
        c.ok(matches!(dec, Ok(Value::Real(y)) if y.to_bits() == x.to_bits()), &format!("float8 round trip {}", x));
    }
    for t in ["", "plain", "\u{e9}t\u{e9} 'quoted' \"dq\" ; --"] {
        let dec = decode_value(OID_TEXT, &encode_param(&Value::Text(s(t))));
        c.ok(matches!(dec, Ok(Value::Text(u)) if u == t), &format!("text round trip {:?}", t));
    }
    for b in [Vec::new(), vec![0u8, 255, 1], vec![7u8; 300]] {
        let dec = decode_value(OID_BYTEA, &encode_param(&Value::Blob(b.clone())));
        c.ok(matches!(dec, Ok(Value::Blob(u)) if u == b), "bytea round trip");
    }
    c.ok(encode_param(&Value::Null).is_none() && matches!(decode_value(OID_INT8, &None), Ok(Value::Null)), "NULL both ways");
    c.ok(matches!(decode_value(OID_INT4, &Some(vec![255, 255, 255, 254])), Ok(Value::Int(-2))), "int4 negative");
    c.ok(decode_value(OID_INT8, &Some(vec![0, 1])).is_err(), "int8 of the wrong width refused");
    c.ok(decode_value(OID_TEXT, &Some(vec![0xff, 0xfe])).is_err(), "text that is not UTF-8 refused");
    c.ok(decode_value(1700, &Some(vec![0])).is_err(), "numeric (an undecoded type) refused, not guessed");
}

// ---- SCRAM ----------------------------------------------------------------------------------------

const RFC_NONCE: &[u8] = b"rOprNGfwEbeRWgbNEkqO";
const RFC_SERVER_FIRST: &[u8] = b"r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096";
const RFC_CLIENT_FINAL: &[u8] = b"c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ=";
const RFC_SERVER_FINAL: &[u8] = b"v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=";

fn scram_checks(c: &mut Checks) {
    // RFC 7677 section 3.
    match client_first(b"user", RFC_NONCE) {
        Ok((client, first)) => {
            c.ok(first == b"n,,n=user,r=rOprNGfwEbeRWgbNEkqO".to_vec(), "RFC 7677: client-first message");
            match client.client_final(RFC_SERVER_FIRST, b"pencil") {
                Ok((verifier, fin)) => {
                    c.ok(fin == RFC_CLIENT_FINAL.to_vec(), &format!("RFC 7677: client-final message: {}", String::from_utf8_lossy(&fin)));
                    c.ok(verifier.verify(RFC_SERVER_FINAL).is_ok(), "RFC 7677: server signature accepted");
                    // Planted: a server that does not know the password.
                    let mut forged = RFC_SERVER_FINAL.to_vec();
                    let k = forged.len() - 3;
                    forged[k] = if forged[k] == b'A' { b'B' } else { b'A' };
                    c.ok(verifier.verify(&forged) == Err(ScramError::BadServerSignature), "planted: a tampered server signature is refused");
                    c.ok(verifier.verify(b"v=") == Err(ScramError::BadServerSignature), "planted: an empty server signature is refused");
                    c.ok(verifier.verify(b"e=invalid-proof") == Err(ScramError::ServerError), "server e= answer refused");
                    c.ok(verifier.verify(b"x") == Err(ScramError::Malformed), "malformed server-final refused");
                }
                Err(e) => c.fail(format!("RFC 7677: client-final failed: {}", e.code())),
            }
        }
        Err(e) => c.fail(format!("RFC 7677: client-first failed: {}", e.code())),
    }
    // The wrong password gives a different proof and the server signature does not verify.
    if let Ok((client, _)) = client_first(b"user", RFC_NONCE) {
        if let Ok((verifier, fin)) = client.client_final(RFC_SERVER_FIRST, b"pencil2") {
            c.ok(fin != RFC_CLIENT_FINAL.to_vec() && verifier.verify(RFC_SERVER_FINAL).is_err(), "planted: another password neither proves nor verifies");
        }
    }
    let bad_first: Vec<(&[u8], ScramError, &str)> = vec![
        (b"r=someoneelse123,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096", ScramError::NonceMismatch, "planted: a server nonce that does not extend ours"),
        (b"r=rOprNGfwEbeRWgbNEkqO,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096", ScramError::NonceMismatch, "planted: a server nonce that adds nothing"),
        (b"r=rOprNGfwEbeRWgbNEkqOx,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4095", ScramError::BadIterations, "planted: fewer than 4096 iterations"),
        (b"r=rOprNGfwEbeRWgbNEkqOx,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=99999999", ScramError::BadIterations, "an iteration count above the bound"),
        (b"r=rOprNGfwEbeRWgbNEkqOx,s=W22ZaJ0SNY7soEsUEjb6gQ=,i=4096", ScramError::BadSalt, "a salt that is not canonical base64"),
        (b"r=rOprNGfwEbeRWgbNEkqOx,s=,i=4096", ScramError::BadSalt, "an empty salt"),
        (b"m=ext,r=rOprNGfwEbeRWgbNEkqOx,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096", ScramError::Malformed, "a mandatory extension"),
        (b"r=rOprNGfwEbeRWgbNEkqOx,i=4096,s=W22ZaJ0SNY7soEsUEjb6gQ==", ScramError::Malformed, "attributes out of order"),
        (b"r=rOprNGfwEbeRWgbNEkqOx,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=04096", ScramError::Malformed, "an iteration count with a leading zero"),
        (b"", ScramError::Malformed, "an empty server-first"),
    ];
    for (msg, want, label) in bad_first {
        match client_first(b"", RFC_NONCE) {
            Ok((client, _)) => match client.client_final(msg, b"pencil") {
                Ok(_) => c.fail(format!("{}: accepted", label)),
                Err(e) => c.ok(e == want, &format!("{}: got {}", label, e.code())),
            },
            Err(_) => c.fail(s("client_first")),
        }
    }
    c.ok(matches!(client_first(b"", b"a,b"), Err(ScramError::BadNonce)), "a nonce with a comma refused");
    c.ok(matches!(client_first(b"", b""), Err(ScramError::BadNonce)), "an empty nonce refused");
    c.ok(matches!(client_first(b"a=b", b"abc"), Err(ScramError::BadUser)), "a user name with = refused");
}

// ---- SQL translation ------------------------------------------------------------------------------

fn sql_checks(c: &mut Checks) {
    let schema = db_schema::example::schema();
    let cases: Vec<(&str, Statement, &str)> = vec![
        ("count all", Statement::Count { entity: TAG, filter: Filter::All }, "SELECT COUNT(*) FROM \"tag\" WHERE TRUE"),
        ("by id", Statement::Select(db_query::by_id(TAG, 2)), "SELECT \"id\", \"name\" FROM \"tag\" WHERE (\"id\" = $1) ORDER BY \"id\" ASC NULLS FIRST LIMIT NULLIF($2, -1) OFFSET $3"),
        ("empty Or, desc", Statement::Select(Select { entity: TAG, filter: Filter::Or(Vec::new()), order: vec![(Col::Field(0), Dir::Desc)], limit: None, offset: 4 }),
            "SELECT \"id\", \"name\" FROM \"tag\" WHERE FALSE ORDER BY \"name\" DESC NULLS LAST, \"id\" ASC NULLS FIRST LIMIT NULLIF($1, -1) OFFSET $2"),
        ("not empty And", Statement::Delete { entity: TAG, filter: Filter::Not(Box::new(Filter::And(Vec::new()))) }, "DELETE FROM \"tag\" WHERE (NOT TRUE)"),
        ("update", Statement::Update { entity: TAG, id: 3, values: vec![Value::Text(s("x"))] }, "UPDATE \"tag\" SET \"name\" = $1 WHERE \"id\" = $2"),
        ("in and nulls", Statement::Count { entity: NOTE, filter: Filter::And(vec![Filter::In { col: Col::Field(6), values: vec![Value::Int(1), Value::Int(2)] }, Filter::IsNull(Col::Field(7)), Filter::NotNull(Col::Id)]) },
            "SELECT COUNT(*) FROM \"note\" WHERE ((\"due_day\" IN ($1, $2)) AND (\"author\" IS NULL) AND (\"id\" IS NOT NULL))"),
    ];
    for (label, st, want) in cases {
        match render(&schema, &st) {
            Ok(r) => match translate(&r.sql) {
                Ok(got) => c.ok(got == want, &format!("translate {}: {}", label, got)),
                Err(e) => c.fail(format!("translate {}: refused {}", label, e.code())),
            },
            Err(_) => c.fail(format!("render {}", label)),
        }
    }
    let raw: Vec<(&str, Result<&str, TranslateError>)> = vec![
        ("WHERE 2", Err(TranslateError::BareNumber)),
        ("WHERE 10", Err(TranslateError::BareNumber)),
        ("WHERE 1x", Err(TranslateError::BareNumber)),
        ("a; DROP TABLE x", Err(TranslateError::Forbidden)),
        ("a = $1", Err(TranslateError::Forbidden)),
        ("a -- comment", Err(TranslateError::Forbidden)),
        ("a /* c */", Err(TranslateError::Forbidden)),
        ("a \\ b", Err(TranslateError::Forbidden)),
        ("a\nb", Err(TranslateError::Forbidden)),
        ("\u{e9}", Err(TranslateError::Forbidden)),
        ("'open", Err(TranslateError::Unterminated)),
        ("\"open", Err(TranslateError::Unterminated)),
        ("a = ? ", Err(TranslateError::BadPlaceholder)),
        ("a = ?0", Err(TranslateError::BadPlaceholder)),
        ("a = ?1x", Err(TranslateError::BadPlaceholder)),
        ("LIMIT 5", Err(TranslateError::BadLimit)),
        ("LIMIT", Err(TranslateError::BadLimit)),
        ("a = '1; -- $' AND \"ASC\" = ?12", Ok("a = '1; -- $' AND \"ASC\" = $12")),
        ("'it''s' ASCII DESCx", Ok("'it''s' ASCII DESCx")),
        ("x1 = ?3", Ok("x1 = $3")),
    ];
    for (input, want) in raw {
        let got = translate(input);
        let ok = match (&got, &want) {
            (Ok(g), Ok(w)) => g == w,
            (Err(g), Err(w)) => g == w,
            _ => false,
        };
        let shown = match &got {
            Ok(g) => g.clone(),
            Err(e) => s(e.code()),
        };
        c.ok(ok, &format!("translate {:?}: {}", input, shown));
    }
}

// ---- DDL ------------------------------------------------------------------------------------------

fn texts(schema: &Schema, st: &Statement, catalog: &Catalog) -> Result<Vec<String>, String> {
    match ddl_texts(schema, st, catalog) {
        Ok(t) => Ok(t.into_iter().map(|(sql, _)| sql).collect()),
        Err(e) => Err(db_query::describe(&e)),
    }
}

fn field(name: &str, ty: FieldType, nullable: bool, default: Option<Value>) -> FieldDef {
    FieldDef { name: s(name), ty, nullable, default }
}

fn ddl_checks(c: &mut Checks) {
    let schema = db_schema::example::schema();
    let none = Catalog::empty();
    let tag = texts(&schema, &Statement::CreateTable { entity: TAG }, &none);
    c.ok(tag == Ok(vec![s("CREATE TABLE \"tag\" (\"id\" BIGINT GENERATED BY DEFAULT AS IDENTITY (SEQUENCE NAME \"_seq_tag\") CONSTRAINT \"_pk_tag\" PRIMARY KEY, \"name\" TEXT COLLATE \"C\" NOT NULL, CONSTRAINT \"cf_tag_name\" CHECK (octet_length(\"name\") BETWEEN 1 AND 40))")]), &format!("create tag: {:?}", tag));
    let note = texts(&schema, &Statement::CreateTable { entity: NOTE }, &none);
    let want_note = "CREATE TABLE \"note\" (\"id\" BIGINT GENERATED BY DEFAULT AS IDENTITY (SEQUENCE NAME \"_seq_note\") CONSTRAINT \"_pk_note\" PRIMARY KEY, \"title\" TEXT COLLATE \"C\" NOT NULL, \"body\" TEXT COLLATE \"C\" NOT NULL DEFAULT '', \"priority\" BIGINT NOT NULL DEFAULT 3, \"pinned\" BIGINT NOT NULL DEFAULT 0, \"status\" TEXT COLLATE \"C\" NOT NULL DEFAULT 'draft', \"created_day\" BIGINT NOT NULL, \"due_day\" BIGINT, \"author\" BYTEA, CONSTRAINT \"cf_note_title\" CHECK (octet_length(\"title\") BETWEEN 1 AND 120), CONSTRAINT \"cf_note_body\" CHECK (octet_length(\"body\") BETWEEN 0 AND 10000), CONSTRAINT \"cf_note_priority\" CHECK (\"priority\" BETWEEN 1 AND 5), CONSTRAINT \"cf_note_pinned\" CHECK (\"pinned\" IN (0, 1)), CONSTRAINT \"cf_note_status\" CHECK (\"status\" IN ('draft', 'published', 'archived')), CONSTRAINT \"cf_note_created_day\" CHECK (\"created_day\" BETWEEN 0 AND 100000), CONSTRAINT \"cf_note_due_day\" CHECK (\"due_day\" BETWEEN 0 AND 100000), CONSTRAINT \"cf_note_author\" CHECK (octet_length(\"author\") <= 64), CONSTRAINT \"ck_note_due_after_created\" CHECK ((\"due_day\" >= \"created_day\")))";
    c.ok(note == Ok(vec![s(want_note)]), &format!("create note: {:?}", note));
    let both = Catalog { tables: vec![s("tag"), s("note")], foreign_keys: Vec::new() };
    let link = texts(&schema, &Statement::CreateTable { entity: NOTE_TAG }, &both);
    let want_link = "CREATE TABLE \"note_tag\" (\"id\" BIGINT GENERATED BY DEFAULT AS IDENTITY (SEQUENCE NAME \"_seq_note_tag\") CONSTRAINT \"_pk_note_tag\" PRIMARY KEY, \"note\" BIGINT NOT NULL, \"tag\" BIGINT NOT NULL, CONSTRAINT \"cf_note_tag_note\" CHECK (\"note\" >= 1), CONSTRAINT \"cf_note_tag_tag\" CHECK (\"tag\" >= 1), CONSTRAINT \"fk_note_tag_note\" FOREIGN KEY (\"note\") REFERENCES \"note\" (\"id\") ON DELETE CASCADE, CONSTRAINT \"fk_note_tag_tag\" FOREIGN KEY (\"tag\") REFERENCES \"tag\" (\"id\") ON DELETE RESTRICT)";
    c.ok(link == Ok(vec![s(want_link)]), &format!("create note_tag after its targets: {:?}", link));
    // Forward references: note_tag first, then its targets add the pending foreign keys.
    let early = texts(&schema, &Statement::CreateTable { entity: NOTE_TAG }, &none);
    c.ok(matches!(&early, Ok(t) if t.len() == 1 && !t[0].contains("FOREIGN KEY")), "a forward reference is not inlined");
    let only_link = Catalog { tables: vec![s("note_tag")], foreign_keys: Vec::new() };
    let tag_after = texts(&schema, &Statement::CreateTable { entity: TAG }, &only_link);
    c.ok(matches!(&tag_after, Ok(t) if t.len() == 2 && t[1] == "ALTER TABLE \"note_tag\" ADD CONSTRAINT \"fk_note_tag_tag\" FOREIGN KEY (\"tag\") REFERENCES \"tag\" (\"id\") ON DELETE RESTRICT"), &format!("the target adds the pending foreign key: {:?}", tag_after));
    let done = Catalog { tables: vec![s("note_tag")], foreign_keys: vec![s("fk_note_tag_tag")] };
    c.ok(matches!(texts(&schema, &Statement::CreateTable { entity: TAG }, &done), Ok(t) if t.len() == 1), "an existing foreign key is not added twice");
    let uq = texts(&schema, &Statement::CreateUnique { entity: NOTE_TAG, unique: 0 }, &none);
    c.ok(uq == Ok(vec![s("CREATE UNIQUE INDEX \"uq_note_tag_pair\" ON \"note_tag\" (\"note\", \"tag\")")]), &format!("create unique: {:?}", uq));
    let ix = texts(&schema, &Statement::CreateRefIndex { entity: NOTE_TAG, field: 1 }, &none);
    c.ok(ix == Ok(vec![s("CREATE INDEX \"ix_note_tag_tag\" ON \"note_tag\" (\"tag\")")]), &format!("create ref index: {:?}", ix));
    let drop = ddl_texts(&schema, &Statement::DropTable { name: s("tag") }, &none);
    c.ok(matches!(&drop, Ok(t) if t.len() == 1 && t[0].0 == "DROP TABLE \"tag\"" && t[0].1.is_empty()), "drop table drops the table (and its owned identity sequence)");
    c.ok(matches!(texts(&schema, &Statement::DropTable { name: s("Tag; x") }, &none), Err(_)), "drop table of a non-identifier refused");
    c.ok(matches!(texts(&schema, &Statement::MetaGet, &none), Err(_)), "MetaGet is not DDL");
    c.ok(matches!(texts(&schema, &Statement::Select(db_query::by_id(TAG, 1)), &none), Err(_)), "a query is not DDL");

    // AddColumn with its named check.
    let fields = vec![
        field("label", FieldType::Text { min_len: 1, max_len: 20 }, false, None),
        field("weight", FieldType::Int { min: 0, max: 100 }, false, Some(Value::Int(7))),
    ];
    let node = EntityDef { name: s("node"), fields, uniques: Vec::new(), checks: Vec::new() };
    match Schema::new(vec![node]) {
        Ok(g) => {
            let add = texts(&g, &Statement::AddColumn { entity: 0, field: 1 }, &none);
            c.ok(add == Ok(vec![s("ALTER TABLE \"node\" ADD COLUMN \"weight\" BIGINT NOT NULL DEFAULT 7 CONSTRAINT \"cf_node_weight\" CHECK (\"weight\" BETWEEN 0 AND 100)")]), &format!("add column: {:?}", add));
        }
        Err(_) => c.fail(s("node schema")),
    }

    // Planted: names Postgres would truncate or shadow.
    let long = EntityDef {
        name: "e".repeat(40),
        fields: vec![field(&"f".repeat(30), FieldType::Int { min: 0, max: 1 }, false, None)],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    match Schema::new(vec![long]) {
        Ok(g) => c.ok(matches!(ddl_texts(&g, &Statement::CreateTable { entity: 0 }, &none), Err(DbError::Misuse(_))), "planted: a constraint name above 63 bytes is refused, not truncated"),
        Err(_) => c.fail(s("long schema")),
    }
    let pg = EntityDef { name: s("pg_class"), fields: vec![field("a", FieldType::Bool, true, None)], uniques: Vec::new(), checks: Vec::new() };
    match Schema::new(vec![pg]) {
        Ok(g) => {
            c.ok(matches!(ddl_texts(&g, &Statement::CreateTable { entity: 0 }, &none), Err(DbError::Misuse(_))), "planted: a pg_* table name is refused");
            c.ok(matches!(insert_text(&g, 0, &[Value::Null]), Err(DbError::Misuse(_))), "planted: an insert into a pg_* table is refused");
        }
        Err(_) => c.fail(s("pg schema")),
    }
    let uq_long = EntityDef {
        name: "t".repeat(30),
        fields: vec![field("a", FieldType::Bool, false, None)],
        uniques: vec![UniqueDef { name: "u".repeat(40), fields: vec![0] }],
        checks: Vec::new(),
    };
    match Schema::new(vec![uq_long]) {
        Ok(g) => c.ok(matches!(ddl_texts(&g, &Statement::CreateUnique { entity: 0, unique: 0 }, &none), Err(DbError::Misuse(_))), "a unique index name above 63 bytes is refused"),
        Err(_) => c.fail(s("long unique schema")),
    }
    c.ok(pg_name_ok("a") && !pg_name_ok(&"a".repeat(64)) && pg_name_ok(&"a".repeat(63)) && !pg_name_ok("pg_x") && !pg_name_ok(""), "pg_name_ok bounds");

    // The primary key is named `_pk_<entity>` and the identity sequence `_seq_<entity>`:
    // entities called `<other>_pkey` or `<other>_id_seq` (valid for db_schema) must not collide
    // with Postgres's default `<table>_pkey` index or `<table>_id_seq` sequence.
    let item = EntityDef { name: s("item"), fields: vec![field("a", FieldType::Bool, true, None)], uniques: Vec::new(), checks: Vec::new() };
    let item_pkey = EntityDef { name: s("item_pkey"), fields: vec![field("b", FieldType::Bool, true, None)], uniques: Vec::new(), checks: Vec::new() };
    match Schema::new(vec![item, item_pkey]) {
        Ok(g) => {
            let a = texts(&g, &Statement::CreateTable { entity: 0 }, &none);
            let b = texts(&g, &Statement::CreateTable { entity: 1 }, &none);
            c.ok(matches!(&a, Ok(t) if t.len() == 1 && t[0].contains("CONSTRAINT \"_pk_item\" PRIMARY KEY")), &format!("planted: the primary key of item is named _pk_item: {:?}", a));
            c.ok(matches!(&a, Ok(t) if t.len() == 1 && t[0].contains("(SEQUENCE NAME \"_seq_item\")")), &format!("planted: the identity sequence of item is named _seq_item: {:?}", a));
            c.ok(matches!(&b, Ok(t) if t.len() == 1 && t[0].contains("CONSTRAINT \"_pk_item_pkey\" PRIMARY KEY")), "the primary key of item_pkey is named _pk_item_pkey");
        }
        Err(_) => c.fail(s("item/item_pkey schema")),
    }
    // Entity names are at most 48 bytes (db_schema), so `_pk_` + 48 = 52 and `_seq_` + 48 = 53 fit 63.
    let widest = EntityDef { name: "w".repeat(db_schema::MAX_NAME_BYTES), fields: vec![field("a", FieldType::Bool, true, None)], uniques: Vec::new(), checks: Vec::new() };
    c.ok(pg_name_ok(&pk_name(&widest)) && pg_name_ok(&seq_name(&widest)), "primary-key and identity-sequence names of the longest entity name fit 63 bytes");

    // Insert text: id generated by identity sequence, RETURNING id, a Null typed as its column.
    match insert_text(&schema, NOTE_TAG, &[Value::Int(1), Value::Null]) {
        Ok((sql, types)) => {
            c.ok(sql == "INSERT INTO \"note_tag\" (\"note\", \"tag\") VALUES ($1, $2) RETURNING \"id\"", &format!("insert text: {}", sql));
            c.ok(types == vec![OID_INT8, OID_INT8], "insert parameter types (a Null takes its column's type)");
        }
        Err(e) => c.fail(format!("insert text: {}", db_query::describe(&e))),
    }
    c.ok(insert_text(&schema, 99, &[]).is_err(), "insert into an entity out of range refused");
    c.ok(lock_key("a") != lock_key("b") && lock_key("a") == lock_key("a"), "lock keys differ per schema and are stable");
}

// ---- error mapping --------------------------------------------------------------------------------

fn fields(code: &str, constraint: &str, table: &str, column: &str) -> ErrorFields {
    ErrorFields { severity: s("ERROR"), code: s(code), message: s("m"), constraint: s(constraint), table: s(table), column: s(column) }
}

fn is_constraint(e: &DbError, kind: ConstraintKind, entity: &str, name: &str) -> bool {
    matches!(e, DbError::Constraint { kind: k, entity: en, name: n } if *k == kind && en == entity && n == name)
}

fn errmap_checks(c: &mut Checks) {
    let schema = db_schema::example::schema();
    c.ok(matches!(map_error(&fields("55P03", "", "", ""), &schema, "tag"), DbError::Busy), "55P03 is Busy");
    c.ok(matches!(map_error(&fields("40001", "", "", ""), &schema, "tag"), DbError::Busy), "40001 is Busy");
    c.ok(matches!(map_error(&fields("40P01", "", "", ""), &schema, "tag"), DbError::Busy), "40P01 is Busy");
    c.ok(is_constraint(&map_error(&fields("23505", "uq_tag_name", "tag", ""), &schema, "tag"), ConstraintKind::Unique, "tag", "uq_tag_name"), "23505 declared unique");
    c.ok(is_constraint(&map_error(&fields("23505", "_pk_tag", "tag", ""), &schema, "tag"), ConstraintKind::Unique, "tag", ""), "23505 primary key has no name");
    c.ok(is_constraint(&map_error(&fields("23514", "cf_note_priority", "note", ""), &schema, "note"), ConstraintKind::Check, "note", "cf_note_priority"), "23514 field check");
    c.ok(is_constraint(&map_error(&fields("23514", "ck_note_due_after_created", "note", ""), &schema, "tag"), ConstraintKind::Check, "note", "ck_note_due_after_created"), "23514 belongs to the declaring entity");
    c.ok(is_constraint(&map_error(&fields("23514", "ck_note_due_after_created", "", ""), &schema, "tag"), ConstraintKind::Check, "note", "ck_note_due_after_created"), "23514 without a table field: the declaring entity, not the statement's");
    c.ok(is_constraint(&map_error(&fields("23502", "", "note", "title"), &schema, "note"), ConstraintKind::NotNull, "note", "title"), "23502 not null names the column");
    c.ok(is_constraint(&map_error(&fields("23503", "fk_note_tag_tag", "note_tag", ""), &schema, "tag"), ConstraintKind::ForeignKey, "tag", ""), "23503 is the statement's entity, no name");
    c.ok(is_constraint(&map_error(&fields("23001", "fk_note_tag_tag", "note_tag", ""), &schema, "tag"), ConstraintKind::ForeignKey, "tag", ""), "23001 restrict is ForeignKey");
    c.ok(matches!(map_error(&fields("42P07", "", "", ""), &schema, "tag"), DbError::Io(_)), "anything else is Io");
}

// ---- configuration ------------------------------------------------------------------------------

fn config_checks(c: &mut Checks) {
    let ok = PgBackend::new(PgConfig::new("127.0.0.1", 5432, "u", "d", "app"));
    c.ok(ok.is_ok(), "a loopback configuration is accepted");
    let remote = PgBackend::new(PgConfig::new("192.0.2.10", 5432, "u", "d", "app"));
    c.ok(matches!(remote, Err(DbError::Misuse(_))), "planted: a non-loopback host is refused without dangerously_plaintext");
    let remote_ok = PgBackend::new(PgConfig::new("192.0.2.10", 5432, "u", "d", "app").dangerously_plaintext());
    c.ok(remote_ok.is_ok(), "a non-loopback host with dangerously_plaintext is accepted");
    for bad in ["App", "pg_app", "a-b", "", "x\"; DROP SCHEMA public"] {
        c.ok(matches!(PgBackend::new(PgConfig::new("127.0.0.1", 5432, "u", "d", bad)), Err(DbError::Misuse(_))), &format!("schema name {:?} refused", bad));
    }
    c.ok(matches!(PgBackend::new(PgConfig::new("127.0.0.1", 5432, "u", "d", "app").with_busy_timeout_ms(0)), Err(DbError::Misuse(_))), "busy timeout 0 (wait forever) refused");
    c.ok(matches!(PgBackend::new(PgConfig::new("127.0.0.1", 5432, "u", "d", "app").with_busy_timeout_ms(30000)), Err(DbError::Misuse(_))), "a read timeout that does not exceed the busy timeout refused");
}

// ---- start-up and protocol guards against a fake server (loopback, no PostgreSQL) -------------

/// How the fake server behaves after reading the StartupMessage.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fake {
    /// AuthenticationOk at once (trust), client_encoding UTF8, then answers every pipeline:
    /// the first (the session settings) with no data, later ones with one int8 column and one
    /// DataRow of `width` cells.
    Trust { width: usize },
    /// As `Trust`, but refuses every later pipeline with a unique violation and stays usable.
    Refuse,
    /// As `Trust`, but closes the connection instead of answering a later pipeline.
    Cut,
    /// Starts SCRAM, reads the client's first message, then says AuthenticationOk without ever
    /// sending the server signature.
    ScramThenOk,
    /// ReadyForQuery without any authentication message.
    ReadyFirst,
    /// AuthenticationOk, then client_encoding LATIN1.
    Latin1,
    /// AuthenticationOk and ReadyForQuery, never reporting client_encoding.
    NoEncoding,
    /// AuthenticationOk and then empty NoticeResponses, one byte every 300 ms, for 8 s; then the
    /// session opens.
    Drip,
}

fn be32(n: usize) -> [u8; 4] {
    [(n >> 24) as u8, (n >> 16) as u8, (n >> 8) as u8, n as u8]
}

fn backend_msg(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend_from_slice(&be32(body.len() + 4));
    out.extend_from_slice(body);
    out
}

fn read_n(stream: &mut TcpStream, n: usize) -> Option<Vec<u8>> {
    let mut out = vec![0u8; n];
    let mut got = 0;
    while got < n {
        match stream.read(&mut out[got..]) {
            Ok(0) | Err(_) => return None,
            Ok(k) => got += k,
        }
    }
    Some(out)
}

fn len_of(b: &[u8]) -> usize {
    ((b[0] as usize) << 24) | ((b[1] as usize) << 16) | ((b[2] as usize) << 8) | (b[3] as usize)
}

/// One frontend message: its tag and body.
fn read_frontend(stream: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let head = read_n(stream, 5)?;
    let n = len_of(&head[1..5]);
    if n < 4 || n > 1 << 20 {
        return None;
    }
    let body = read_n(stream, n - 4)?;
    Some((head[0], body))
}

fn encoding(value: &str) -> Vec<u8> {
    let mut body = b"client_encoding\0".to_vec();
    body.extend_from_slice(value.as_bytes());
    body.push(0);
    backend_msg(b'S', &body)
}

/// Answers every pipeline of an open session, until the client ends it.
fn answer(stream: &mut TcpStream, mode: Fake) {
    let ready = backend_msg(b'Z', b"I");
    let width = if let Fake::Trust { width } = mode { width } else { 1 };
    let mut round = 0;
    loop {
        let mut executes = 0;
        loop {
            match read_frontend(stream) {
                Some((b'E', _)) => executes += 1,
                Some((b'S', _)) => break,
                Some((b'X', _)) | None => return,
                Some(_) => {}
            }
        }
        if round > 0 && mode == Fake::Cut {
            return;
        }
        let mut reply: Vec<u8> = Vec::new();
        if round > 0 && mode == Fake::Refuse {
            executes = 0;
            reply.extend_from_slice(&backend_msg(b'E', b"SERROR\0VERROR\0C23505\0Mduplicate key\0\0"));
        }
        for _ in 0..executes {
            reply.extend_from_slice(&backend_msg(b'1', b""));
            reply.extend_from_slice(&backend_msg(b'2', b""));
            if round == 0 {
                reply.extend_from_slice(&backend_msg(b'n', b""));
                reply.extend_from_slice(&backend_msg(b'C', b"SET\0"));
            } else {
                let mut rd = vec![0, 1];
                rd.extend_from_slice(b"count\0");
                rd.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 20, 0, 8, 255, 255, 255, 255, 0, 1]);
                reply.extend_from_slice(&backend_msg(b'T', &rd));
                let mut dr = vec![0, width as u8];
                for _ in 0..width {
                    dr.extend_from_slice(&[0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 7]);
                }
                reply.extend_from_slice(&backend_msg(b'D', &dr));
                reply.extend_from_slice(&backend_msg(b'C', b"SELECT 1\0"));
            }
        }
        reply.extend_from_slice(&ready);
        if stream.write_all(&reply).is_err() {
            return;
        }
        round += 1;
    }
}

fn serve(stream: &mut TcpStream, mode: Fake) {
    let head = match read_n(stream, 4) {
        Some(h) => h,
        None => return,
    };
    let n = len_of(&head);
    if n < 8 || read_n(stream, n - 4).is_none() {
        return;
    }
    let ok = backend_msg(b'R', &[0, 0, 0, 0]);
    let ready = backend_msg(b'Z', b"I");
    let mut out: Vec<u8> = Vec::new();
    match mode {
        Fake::Trust { .. } | Fake::Refuse | Fake::Cut => {
            out.extend_from_slice(&ok);
            out.extend_from_slice(&encoding("UTF8"));
            out.extend_from_slice(&ready);
            let _ = stream.write_all(&out);
        }
        Fake::ScramThenOk => {
            let mut sasl = vec![0, 0, 0, 10];
            sasl.extend_from_slice(b"SCRAM-SHA-256\0\0");
            if stream.write_all(&backend_msg(b'R', &sasl)).is_err() {
                return;
            }
            if read_frontend(stream).is_none() {
                return;
            }
            out.extend_from_slice(&ok);
            out.extend_from_slice(&encoding("UTF8"));
            out.extend_from_slice(&ready);
            let _ = stream.write_all(&out);
        }
        Fake::ReadyFirst => {
            out.extend_from_slice(&encoding("UTF8"));
            out.extend_from_slice(&ready);
            let _ = stream.write_all(&out);
        }
        Fake::Latin1 => {
            out.extend_from_slice(&ok);
            out.extend_from_slice(&encoding("LATIN1"));
            out.extend_from_slice(&ready);
            let _ = stream.write_all(&out);
        }
        Fake::NoEncoding => {
            out.extend_from_slice(&ok);
            out.extend_from_slice(&ready);
            let _ = stream.write_all(&out);
        }
        Fake::Drip => {
            let mut data = ok.clone();
            for _ in 0..3 {
                data.extend_from_slice(&backend_msg(b'N', b"\0"));
            }
            for b in data.iter() {
                if stream.write_all(&[*b]).is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(300));
            }
            out.extend_from_slice(&encoding("UTF8"));
            out.extend_from_slice(&ready);
            let _ = stream.write_all(&out);
        }
    }
    // Go on like a good server: a client that lets the fault pass then connects, and the check says so.
    answer(stream, mode);
}

/// The fake servers' ports: CASCABEL_PG_FAKE_PORTS (`LO-HI`), default 4850-4859.
fn port_range() -> (u16, u16) {
    let text = std::env::var("CASCABEL_PG_FAKE_PORTS").unwrap_or_else(|_| s("4850-4859"));
    let mut parts = text.split('-');
    let lo = parts.next().and_then(|p| p.parse::<u16>().ok()).unwrap_or(4850);
    let hi = parts.next().and_then(|p| p.parse::<u16>().ok()).unwrap_or(lo);
    (lo, hi)
}

/// Starts a fake server for one connection on a port in the range; its port.
fn fake(mode: Fake) -> Option<u16> {
    let (lo, hi) = port_range();
    let mut port: u16 = lo;
    let listener = loop {
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(l) => break l,
            Err(_) => {
                if port >= hi {
                    return None;
                }
                port += 1;
            }
        }
    };
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
            serve(&mut stream, mode);
        }
    });
    Some(port)
}

fn fake_config(port: u16, password: bool) -> PgConfig {
    let config = PgConfig::new("127.0.0.1", port, "u", "d", "app").with_busy_timeout_ms(1).with_read_timeout_ms(2000);
    if password {
        config.with_password(Password::new(s("not-used-by-a-fake-server")))
    } else {
        config
    }
}

/// Connects (ReadOnly) to a fake server; the connection or the error text.
fn fake_connect(mode: Fake, password: bool) -> Result<db_postgres::PgConn, String> {
    let port = match fake(mode) {
        Some(p) => p,
        None => return Err(s("no free port for the fake server (CASCABEL_PG_FAKE_PORTS)")),
    };
    match PgBackend::new(fake_config(port, password)) {
        Ok(pg) => pg.connect(OpenMode::ReadOnly).map_err(|e| db_query::describe(&e)),
        Err(e) => Err(db_query::describe(&e)),
    }
}

/// `what` holds if the connection was refused because of `why`. A failure prints what happened instead, so
/// that scripts/planted.sh can tell a planted bug from a server that did not answer in time.
fn refused_with(c: &mut Checks, r: Result<db_postgres::PgConn, String>, why: &str, what: &str) {
    match r {
        Ok(_) => c.fail(format!("{}: connected", what)),
        Err(text) => c.ok(text.starts_with("io") && text.contains(why), &format!("{}: {}", what, text)),
    }
}

fn fake_server_checks(c: &mut Checks) {
    // This peer completes session setup but returns 7 instead of 1.
    match fake(Fake::Trust { width: 1 }) {
        Some(port) => match PgBackend::new(fake_config(port, false)) {
            Ok(pg) => c.ok(
                matches!(pg.probe(), Err(DbError::Io(text)) if text == "unexpected readiness result"),
                "probe refuses an unexpected result after a successful connection",
            ),
            Err(_) => c.fail(s("probe configuration")),
        },
        None => c.fail(s("probe fake server")),
    }
    let schema = db_schema::example::schema();
    let count = Statement::Count { entity: TAG, filter: Filter::All };
    // The harness itself: trust without a password connects and reads the fake row.
    match fake_connect(Fake::Trust { width: 1 }, false) {
        Ok(mut conn) => {
            let rows = conn.query(&schema, &count);
            c.ok(matches!(&rows, Ok(r) if r.len() == 1 && r[0].len() == 1 && matches!(r[0][0], Value::Int(7))), "fake server: trust without a password connects and reads (harness sanity)");
            c.ok(!conn.is_broken(), "is_broken: a connection that works is not");
        }
        Err(e) => c.fail(format!("fake server: trust without a password: {}", e)),
    }
    refused_with(c, fake_connect(Fake::Trust { width: 1 }, true), "without SCRAM", "planted: AuthenticationOk without SCRAM is refused when a password is configured");
    refused_with(c, fake_connect(Fake::ScramThenOk, true), "skipped the SCRAM server signature", "planted: AuthenticationOk before the SCRAM server signature is refused");
    refused_with(c, fake_connect(Fake::ReadyFirst, false), "ready before authentication", "planted: ReadyForQuery before authentication is refused");
    refused_with(c, fake_connect(Fake::Latin1, false), "did not accept client_encoding UTF8", "planted: a server encoding other than UTF8 is refused");
    refused_with(c, fake_connect(Fake::NoEncoding, false), "did not report client_encoding", "a server that never reports client_encoding is refused");
    match fake_connect(Fake::Trust { width: 2 }, false) {
        Ok(mut conn) => {
            let rows = conn.query(&schema, &count);
            c.ok(matches!(&rows, Err(DbError::Io(t)) if t.contains("DataRow width")), &format!("planted: a DataRow wider than its RowDescription is refused: {:?}", rows.map(|r| r.len()).map_err(|e| db_query::describe(&e))));
            c.ok(conn.is_broken(), "is_broken: after a protocol error");
        }
        Err(e) => c.fail(format!("fake server: width: {}", e)),
    }
    match fake_connect(Fake::Refuse, false) {
        Ok(mut conn) => {
            let refused = conn.query(&schema, &count).is_err() && conn.query(&schema, &count).is_err();
            c.ok(refused && !conn.is_broken(), "is_broken: not after statements the server refused");
        }
        Err(e) => c.fail(format!("fake server: refuse: {}", e)),
    }
    match fake_connect(Fake::Cut, false) {
        Ok(mut conn) => {
            let before = conn.is_broken();
            let cut = conn.query(&schema, &count).is_err();
            c.ok(!before && cut && conn.is_broken(), "is_broken: once the server closed the connection");
        }
        Err(e) => c.fail(format!("fake server: cut: {}", e)),
    }
    // The read timeout bounds a whole reply: a server trickling one byte every 300 ms (each
    // read well inside the 2 s timeout) is cut off at about 2 s, not after its 8 s.
    let start = Instant::now();
    let dripped = fake_connect(Fake::Drip, false);
    let ms = start.elapsed().as_millis();
    refused_with(c, dripped, "timed out", "planted: a trickling server is cut off by the read timeout per reply");
    c.ok(ms < 4000, &format!("a trickling server is cut off within 4 s (took {} ms)", ms));
}

// ---- TLS: the pure SSLRequest frames ---------------------------------------------------------
// The negotiation itself runs only in the TLS build (shell/src/lib_tls.rs), whose only TLS layer
// is the verifying `PgTlsRoots`; it is checked there against fake servers doing real handshakes
// (tests/tls_check.rs, pg_tls_check). The plain build has no TLS layer and no way to add one.

fn tls_checks(c: &mut Checks) {
    c.ok(frame::ssl_request() == vec![0, 0, 0, 8, 4, 210, 22, 47], "SSLRequest bytes (length 8, code 80877103)");
    c.ok(frame::ssl_answer(b'S') == SslAnswer::Accept && frame::ssl_answer(b'N') == SslAnswer::Refuse, "SSLRequest answers S and N");
    c.ok(frame::ssl_answer(b'E') == SslAnswer::Bad && frame::ssl_answer(0) == SslAnswer::Bad && frame::ssl_answer(b's') == SslAnswer::Bad, "planted: any other SSLRequest answer (E, NUL, s) is Bad, never a refusal to continue from");
    // The plain build: a TLS server name alone does not make a remote host acceptable.
    c.ok(matches!(PgBackend::new(PgConfig::new("192.0.2.10", 5432, "u", "d", "app").with_tls_server_name("db.internal.test")), Err(DbError::Misuse(_))), "plain build: a non-loopback host is refused even with a TLS server name (there is no TLS layer)");
}

// ---- live ---------------------------------------------------------------------------------------

fn unique_schema(tag: &str) -> String {
    let nanos = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() % 1_000_000_000,
        Err(_) => 0,
    };
    format!("cbt_{}_{}_{}", tag, std::process::id(), nanos)
}

fn live_backend(tag: &str, busy_ms: u32) -> Option<PgBackend> {
    let config = PgConfig::from_env(&unique_schema(tag))?;
    PgBackend::new(config.with_busy_timeout_ms(busy_ms)).ok()
}

fn finish(c: &mut Checks, pg: &PgBackend, what: &str) {
    if let Err(e) = pg.drop_schema_dangerously() {
        c.fail(format!("drop the {} schema: {}", what, db_query::describe(&e)));
    }
}

fn live(c: &mut Checks) -> bool {
    if PgConfig::from_env("cbt_probe").is_none() {
        return false;
    }
    match live_backend("probe", 100) {
        Some(pg) => c.ok(pg.probe().is_ok(), "live: fresh SELECT 1 without creating a schema"),
        None => c.fail(s("live: probe backend")),
    }
    match live_backend("snapshot", 500) {
        Some(pg) => {
            if let Err(e) = page::snapshot(&pg, c) {
                c.fail(format!("snapshot: {}", db_query::describe(&e)));
            }
            finish(c, &pg, "snapshot");
        }
        None => c.fail(s("live: snapshot backend")),
    }
    match live_backend("rollback", 500) {
        Some(pg) => {
            // Db::open takes ownership, so retain a separate backend for cleanup.
            match PgConfig::from_env(pg.schema()).and_then(|cfg| PgBackend::new(cfg).ok()) {
                Some(backend) => rollback::check(c, backend),
                None => c.fail(s("live: rollback configuration")),
            }
            finish(c, &pg, "rollback");
        }
        None => c.fail(s("live: rollback backend")),
    }
    match live_backend("conf", 100) {
        Some(pg) => {
            c.absorb(conformance_counted(&pg, "conformance[postgres]"));
            finish(c, &pg, "conformance");
        }
        None => c.fail(s("live: conformance backend")),
    }
    match live_backend("diff", 100) {
        Some(pg) => {
            let mut d = differential(&MemBackend::new(), &pg);
            d.failures = std::mem::take(&mut d.failures).into_iter().map(|l| format!("[mem vs postgres] {}", l)).collect();
            c.absorb(d);
            finish(c, &pg, "differential");
        }
        None => c.fail(s("live: differential backend")),
    }
    match live_backend("stress", 5000) {
        Some(pg) => {
            let mut st = stress(&pg, 4, 100, 3);
            st.failures = std::mem::take(&mut st.failures).into_iter().map(|l| format!("[postgres] {}", l)).collect();
            c.absorb(st);
            finish(c, &pg, "stress");
        }
        None => c.fail(s("live: stress backend")),
    }
    // An entity named `<other>_pkey` is created next to `<other>` (the primary key is named
    // `_pk_<entity>`, so no `<table>_pkey` index is made).
    match live_backend("pkey", 100) {
        Some(pg) => {
            let field_a = FieldDef { name: s("a"), ty: FieldType::Bool, nullable: true, default: None };
            let item = EntityDef { name: s("item"), fields: vec![field_a], uniques: Vec::new(), checks: Vec::new() };
            let field_b = FieldDef { name: s("b"), ty: FieldType::Bool, nullable: true, default: None };
            let item_pkey = EntityDef { name: s("item_pkey"), fields: vec![field_b], uniques: Vec::new(), checks: Vec::new() };
            match (Schema::new(vec![item, item_pkey]), pg.connect(OpenMode::ReadWrite)) {
                (Ok(g), Ok(mut w)) => {
                    let a = w.execute(&g, &Statement::CreateTable { entity: 0 });
                    let b = w.execute(&g, &Statement::CreateTable { entity: 1 });
                    c.ok(a.is_ok() && b.is_ok(), &format!("live: entities item and item_pkey both create: {:?}", b.map(|_| ()).map_err(|e| db_query::describe(&e))));
                    let dup = w.execute(&g, &Statement::Insert { entity: 1, values: vec![Value::Null] });
                    c.ok(matches!(dup, Ok(o) if o.last_id == 1), "live: insert into item_pkey");
                }
                _ => c.fail(s("live: pkey schema or connection")),
            }
            finish(c, &pg, "pkey");
        }
        None => c.fail(s("live: pkey backend")),
    }
    // A wrong password must not connect.
    match PgConfig::from_env("cbt_wrongpw") {
        Some(config) => match PgBackend::new(config.with_password(Password::new(s("definitely-not-the-password")))) {
            Ok(pg) => {
                let r = pg.connect(OpenMode::ReadOnly);
                c.ok(matches!(r, Err(DbError::Io(_))), "live: a wrong password is refused");
            }
            Err(_) => c.fail(s("live: wrong-password backend")),
        },
        None => c.fail(s("live: wrong-password config")),
    }
    // A ReadOnly connection to a schema nobody created: zero meta rows, no writes, Io reads.
    match live_backend("ro", 100) {
        Some(pg) => match pg.connect(OpenMode::ReadOnly) {
            Ok(mut ro) => {
                let schema = db_schema::example::schema();
                let meta = ro.query(&schema, &Statement::MetaGet).map(|rows| rows.len()).map_err(|e| db_query::describe(&e));
                c.ok(matches!(meta, Ok(0)), &format!("live: MetaGet on a fresh schema is zero rows: {:?}", meta));
                c.ok(matches!(ro.execute(&schema, &Statement::MetaInit), Err(DbError::Misuse(_))), "live: a ReadOnly connection refuses DDL");
                let v = ro.query(&schema, &Statement::Count { entity: TAG, filter: Filter::Cmp { col: Col::Id, op: CmpOp::Eq, value: Value::Int(1) } });
                c.ok(matches!(v, Err(DbError::Io(_))), "live: a missing table is Io");
            }
            Err(e) => c.fail(format!("live: ReadOnly connect: {}", db_query::describe(&e))),
        },
        None => c.fail(s("live: ReadOnly backend")),
    }
    // db_query::evolve plans on PostgreSQL (tests/evolve_checks.rs).
    let mut m = Checks::new("migration");
    evolve_checks::live_checks(&mut m);
    c.absorb(m);
    let mut so = Checks::new("select_order");
    select_order::live_checks(&mut so);
    c.absorb(so);
    let mut pl = Checks::new("pool_live");
    pool_checks::live_checks(&mut pl);
    c.absorb(pl);
    match live_backend("reset", 500) {
        Some(pg) => {
            let mut sr = Checks::new("session_reset");
            session_reset::live_checks(&mut sr, &pg);
            c.absorb(sr);
            finish(c, &pg, "session reset");
        }
        None => c.fail(s("live: session reset backend")),
    }
    match live_backend("undo", 500) {
        Some(pg) => {
            undo::live_checks(c, &pg);
            finish(c, &pg, "undo");
        }
        None => c.fail(s("live: undo backend")),
    }
    true
}

fn main() {
    let offline_only = std::env::args().any(|a| a == "--offline");
    let fixture = std::env::args().any(|a| a == "--page-fixture");
    let mut admitted = None;
    if !offline_only && (fixture || PgConfig::from_env("cbt_probe").is_some()) {
        // Before anything is written.
        match cleanup_race::admit(fixture) {
            Ok(session) => admitted = Some(session),
            Err(why) => {
                println!("FAIL pg_check refuses this server: {}", why);
                std::process::exit(1);
            }
        }
    }
    let mut c = Checks::new("db_postgres");
    wire_checks(&mut c);
    row_change::offline_checks(&mut c);
    page::offline(&mut c);
    jsonb_append::offline_checks(&mut c);
    value_checks(&mut c);
    scram_checks(&mut c);
    sql_checks(&mut c);
    ddl_checks(&mut c);
    errmap_checks(&mut c);
    config_checks(&mut c);
    fake_server_checks(&mut c);
    undo::offline_checks(&mut c);
    tls_checks(&mut c);
    evolve_checks::offline_checks(&mut c);
    pool_checks::offline_checks(&mut c);
    select_order::offline_checks(&mut c);
    render_drift::offline_checks(&mut c);
    rollback::check(&mut c, MemBackend::new());
    let offline = c.count;
    if fixture {
        match admitted {
            None => c.fail(s("--page-fixture needs a live database")),
            Some(watch) => {
            page::fixture(&mut c);
            row_change::fixture(&mut c);
            jsonb_append::fixture(&mut c);
            cleanup_race::fixture(&mut c, watch);
            println!("page fixture: {} checks", c.count - offline);
            }
        }
    }
    let ran_live = if offline_only { false } else { live(&mut c) };
    for line in &c.failures {
        println!("FAIL {}", line);
    }
    if ran_live {
        println!("live suites: ran against CASCABEL_PG_HOST ({} checks)", c.count - offline);
    } else {
        println!("live suites: skipped (set CASCABEL_PG_HOST, CASCABEL_PG_PORT, CASCABEL_PG_USER, CASCABEL_PG_DATABASE, CASCABEL_PG_PASSWORD)");
    }
    println!("offline checks: {}", offline);
    println!("db_postgres self-check: {} checks, {} failed", c.count, c.failures.len());
    if !c.failures.is_empty() {
        std::process::exit(1);
    }
}
