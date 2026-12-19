// The example in ../USAGE.md (which shows exactly this file). Build: see USAGE.md.
//
// In an app the router makes the evidence: it opens the session cookie, locates the object
// with `TenantTable::locate`, calls `authorize`, and hands the handler `&Allowed`. This file
// does those steps itself, in that order, so it runs without a server.
use std::sync::Arc;

use cascabel_authz::{authorize, issue_session, open_session, own_collection, Allowed, Hmac, Policy, Rule, Subject, Target};
use cascabel_scope::TenantTable;
use db_query::{describe, Col, DbError, Dir, Filter, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, Schema, Value};
use db_sqlite::MemBackend;

const NOTE: usize = 0; // entity index in the schema
const TEXT: usize = 0; // field indexes of `note`
const ACCOUNT: usize = 1;
const NOTE_RESOURCE: u8 = 0;
const VIEW: u8 = 0;
const CREATE: u8 = 1;
const DELETE: u8 = 2;
const EDIT: u8 = 3;
const MEMBER: u8 = 0;

/// The tenant columns are ordinary fields: non-null `Int`s with `min >= 1`.
fn note_def() -> EntityDef {
    let field = |name: &str, ty: FieldType| FieldDef { name: name.to_string(), ty, nullable: false, default: None };
    EntityDef {
        name: "note".to_string(),
        fields: vec![
            field("text", FieldType::Text { min_len: 1, max_len: 200 }),
            field("account", FieldType::Int { min: 1, max: 1_000_000_000 }),
            field("owner", FieldType::Int { min: 1, max: 1_000_000_000 }),
        ],
        uniques: Vec::new(),
        checks: Vec::new(),
    }
}

/// What the server does with a session cookie: only a verified cookie gives a `Subject`.
fn sign_in(key: &Hmac, principal: u64, account: u64) -> Subject {
    let cookie = issue_session(key, &[7u8; 16], principal, account, MEMBER, 2_000_000_000);
    match open_session(key, &cookie, 1_000_000_000) {
        Some(opened) => opened.subject(),
        None => panic!("session refused"),
    }
}

/// What the router's object guard does: locate the row, then decide on that target.
fn guard(notes: &TenantTable<MemBackend>, policy: &Policy, who: Subject, action: u8, id: i64) -> Option<Allowed> {
    let at = notes.locate(id).ok().flatten()?;
    authorize(policy, who, Target { resource: NOTE_RESOURCE, action, object: id as u64, account: at.account, owner: at.owner })
}

/// A `DbError` is a typed value (`NotFound`, `Invalid(issues)`, `Busy`, ...); `describe` names it.
fn ok<T>(result: Result<T, DbError>) -> T {
    match result {
        Ok(value) => value,
        Err(e) => panic!("database: {}", describe(&e)),
    }
}

fn main() {
    // 1. Open the database and hand it to the table: no other handle is kept.
    let schema = Schema::new(vec![note_def()]).ok().expect("schema");
    let def: Arc<EntityDef> = Arc::clone(schema.entity(NOTE).expect("entity"));
    let mut db = Db::open(MemBackend::new(), schema, Vec::new(), default_config()).ok().expect("open");
    db.migrate(MigratePolicy::Safe).ok().expect("migrate");
    let mut notes = match TenantTable::new(db, Arc::clone(&def), NOTE, "account", Some("owner")) {
        Ok(t) => t,
        Err(e) => panic!("note table: {}", e),
    };

    // 2. The policy: members view, create, edit and delete notes (of their own account only).
    let rule = |action| Rule { resource: NOTE_RESOURCE, action, role: MEMBER, owner_only: false };
    let policy = Policy::new(vec![rule(VIEW), rule(CREATE), rule(DELETE), rule(EDIT)]);
    let key = Hmac::new(&[42u8; 32]);
    let ana = sign_in(&key, 1, 10); // principal 1 in account 10
    let bo = sign_in(&key, 2, 20); // principal 2 in account 20

    // 3. Create: collection evidence; the table puts account and owner into the row.
    let create = authorize(&policy, ana, own_collection(&ana, NOTE_RESOURCE, CREATE)).expect("ana may create");
    let mut cs = notes.for_insert(&create);
    cs.put(TEXT, Value::Text("ana's note".to_string()));
    let row = cs.validate().ok().expect("valid row");
    let id = ok(notes.insert(&create, row));

    // 4. List: by tenant. Each account sees only its own rows.
    let view = |who: Subject| authorize(&policy, who, own_collection(&who, NOTE_RESOURCE, VIEW)).expect("view");
    let ana_rows = ok(notes.list(&view(ana).tenant(), Filter::All, vec![(Col::Id, Dir::Asc)]));
    let bo_rows = ok(notes.list(&view(bo).tenant(), Filter::All, Vec::new()));
    println!("ana sees {} note(s): {:?}", ana_rows.len(), ana_rows.iter().map(|r| r.text(TEXT)).collect::<Vec<_>>());
    println!("bo sees {} note(s)", bo_rows.len());
    println!("the stored account is {}", ana_rows[0].int(ACCOUNT));

    // 5. Edit: object evidence. A change that tries to move the row to account 20 is undone:
    //    the table writes the account and owner back before it validates.
    let edit = guard(&notes, &policy, ana, EDIT, id).expect("ana may edit her note");
    let changed = ok(notes.edit(&edit, |row| {
        let mut cs = Changeset::for_update(row);
        cs.put(TEXT, Value::Text("ana's note, edited".to_string()));
        cs.put(ACCOUNT, Value::Int(20));
        Ok(Some(cs))
    }));
    let after = ok(notes.get(&edit)).expect("still there");
    println!("edited: {}; text {:?}, account {}", changed, after.text(TEXT), after.int(ACCOUNT));
    println!("bo sees {} note(s)", ok(notes.list(&view(bo).tenant(), Filter::All, Vec::new())).len());

    // 6. Delete: object evidence. The guard refuses bo (another account) before any handler.
    match guard(&notes, &policy, bo, DELETE, id) {
        Some(_) => println!("unexpected: bo may delete ana's note"),
        None => println!("bo deleting note {}: refused by the guard", id),
    }
    let allowed = guard(&notes, &policy, ana, DELETE, id).expect("ana may delete her note");
    match notes.delete(&allowed) {
        Ok(gone) => println!("ana deleting note {}: {}", allowed.object(), if gone { "deleted" } else { "not found" }),
        Err(e) => println!("delete failed: {}", describe(&e)),
    }
}
