// Self-check for cascabel_scope_rule: the rule on concrete statements (the proof covers every
// statement; these show the shapes a reader expects and catch a spec that says the wrong thing).
use cascabel_scope_rule::{
    assign_class, class_at, class_mark, global_read_allowed, global_write_allowed, guard, in_tenant, mark_at,
    ref_probe, same_class, scope_filter, scope_select, verify_classifications, Account, ClassSlot, EntityClass,
    tenant_row, Mark, Refusal, StrictRefusal,
};
use db_query::{by_id, Col, Filter, Select};
use db_schema::{Changeset, CmpOp, EntityDef, FieldDef, FieldType, ValidRow, Value};
use std::sync::Arc;

fn check(ok: bool, what: &str, failed: &mut u32, count: &mut u32) {
    *count += 1;
    if !ok {
        *failed += 1;
        println!("FAIL {}", what);
    }
}

fn is_guard(f: &Filter, field: usize, tenant: i64) -> bool {
    match f {
        Filter::And(parts) => parts.len() == 2 && match &parts[0] {
            Filter::Cmp { col: Col::Field(c), op: CmpOp::Eq, value: Value::Int(n) } => *c == field && *n == tenant,
            _ => false,
        },
        _ => false,
    }
}

fn code(r: &Result<(), Refusal>) -> &'static str {
    match r {
        Ok(()) => "ok",
        Err(e) => e.code(),
    }
}

/// A checked row of a table with two integer columns, the first nullable.
fn valid(first: Value, second: i64) -> ValidRow {
    let field = |name: &str, nullable: bool| FieldDef { name: String::from(name), ty: FieldType::Int { min: 0, max: 100 }, nullable, default: None };
    let def = Arc::new(EntityDef { name: String::from("t"), fields: vec![field("first", true), field("second", false)], uniques: Vec::new(), checks: Vec::new() });
    let mut cs = Changeset::for_insert(&def);
    cs.put(0, first);
    cs.put(1, Value::Int(second));
    match cs.validate() {
        Ok(row) => row,
        Err(_) => panic!("valid row"),
    }
}

fn row_code(r: &Result<&ValidRow, Refusal>) -> &'static str {
    match r {
        Ok(_) => "ok",
        Err(e) => e.code(),
    }
}

fn main() {
    let (mut failed, mut count) = (0u32, 0u32);
    let marks = vec![Mark::Owned(2), Mark::Global, Mark::Owned(0)];
    let seven = match Account::new(7) { Ok(a) => a, Err(_) => panic!("account") };
    check(Account::new(0).is_err() && Account::new(-3).is_err(), "account must be positive", &mut failed, &mut count);
    check(seven.id() == 7, "account keeps its id", &mut failed, &mut count);
    check(matches!(mark_at(&marks, 1), Some(&Mark::Global)) && mark_at(&marks, 3).is_none(), "mark_at", &mut failed, &mut count);

    // Selects, counts and deletes on an owned entity carry the guard; global and unknown refused.
    match scope_filter(&marks, 0, &seven, Filter::All) {
        Ok(f) => check(is_guard(&f, 2, 7), "owned filter is guarded", &mut failed, &mut count),
        Err(_) => check(false, "owned filter refused", &mut failed, &mut count),
    }
    check(matches!(scope_filter(&marks, 1, &seven, Filter::All), Err(e) if matches!(e.why, Refusal::Global)), "global refused", &mut failed, &mut count);
    check(matches!(scope_filter(&marks, 9, &seven, Filter::All), Err(e) if matches!(e.why, Refusal::OutOfRange)), "unknown refused", &mut failed, &mut count);
    let mut sel = by_id(2, 41);
    sel.limit = Some(3);
    sel.offset = 5;
    match scope_select(&marks, &seven, sel) {
        Ok(s) => check(s.entity == 2 && s.limit == Some(3) && s.offset == 5 && is_guard(&s.filter, 0, 7), "select guarded, rest kept", &mut failed, &mut count),
        Err(_) => check(false, "select refused", &mut failed, &mut count),
    }
    check(is_guard(&guard(4, &seven, Filter::All), 4, 7), "guard shape", &mut failed, &mut count);

    // Writes: the account column must be the tenant's.
    let row = |acct: Value| vec![Value::Text(String::from("t")), Value::Null, acct];
    check(code(&in_tenant(&marks, 0, &seven, &row(Value::Int(7)))) == "ok", "own row writable", &mut failed, &mut count);
    check(code(&in_tenant(&marks, 0, &seven, &row(Value::Int(8)))) == "other_tenant", "other account refused", &mut failed, &mut count);
    check(code(&in_tenant(&marks, 0, &seven, &row(Value::Null))) == "other_tenant", "null account refused", &mut failed, &mut count);
    check(code(&in_tenant(&marks, 1, &seven, &row(Value::Int(7)))) == "global_entity", "global write refused", &mut failed, &mut count);
    check(code(&in_tenant(&marks, 0, &seven, &[Value::Int(7)])) == "out_of_range", "short row refused", &mut failed, &mut count);

    // tenant_row: the row itself comes back, or one fixed reason.
    let marks_of_rows = vec![Mark::Owned(1), Mark::Global, Mark::Owned(0), Mark::Owned(2)];
    let own = valid(Value::Int(8), 7);
    match tenant_row(&marks_of_rows, 0, &seven, &own) {
        Ok(r) => check(matches!(r.values(), [Value::Int(8), Value::Int(7)]) && r.id().is_none(), "own row handed back as it is", &mut failed, &mut count),
        Err(_) => check(false, "own row refused", &mut failed, &mut count),
    }
    check(row_code(&tenant_row(&marks_of_rows, 0, &seven, &valid(Value::Int(7), 8))) == "other_tenant", "row of another account refused, whatever another column holds", &mut failed, &mut count);
    check(row_code(&tenant_row(&marks_of_rows, 2, &seven, &valid(Value::Null, 7))) == "other_tenant", "row with a Null account refused", &mut failed, &mut count);
    check(row_code(&tenant_row(&marks_of_rows, 3, &seven, &own)) == "out_of_range", "row without the account column refused", &mut failed, &mut count);
    check(row_code(&tenant_row(&marks_of_rows, 1, &seven, &own)) == "global_entity", "row of a global entity refused", &mut failed, &mut count);
    check(row_code(&tenant_row(&marks_of_rows, 9, &seven, &own)) == "out_of_range", "row of an unknown entity refused", &mut failed, &mut count);

    // Refs: a Ref to an owned entity is probed with the guard; Null and global targets are not.
    match ref_probe(&marks, &seven, 2, &Value::Int(11)) {
        Ok(Some(s)) => check(s.entity == 2 && s.limit == Some(1) && is_guard(&s.filter, 0, 7), "ref probe guarded", &mut failed, &mut count),
        _ => check(false, "ref probe missing", &mut failed, &mut count),
    }
    check(matches!(ref_probe(&marks, &seven, 2, &Value::Null), Ok(None)), "null ref not probed", &mut failed, &mut count);
    check(matches!(ref_probe(&marks, &seven, 1, &Value::Int(3)), Ok(None)), "global ref not probed", &mut failed, &mut count);
    check(matches!(ref_probe(&marks, &seven, 5, &Value::Int(3)), Err(Refusal::OutOfRange)), "unknown ref target refused", &mut failed, &mut count);
    check(matches!(ref_probe(&marks, &seven, 2, &Value::Text(String::from("11"))), Err(Refusal::OtherTenant)), "ref that is no integer refused", &mut failed, &mut count);
    let _unused: Option<Select> = None;

    // Strict classification verification: exhaustive, idempotent, refuses unclassified and conflict.
    check(same_class(&EntityClass::Owned(1), &EntityClass::Owned(1)), "same_class owned equal", &mut failed, &mut count);
    check(!same_class(&EntityClass::Owned(1), &EntityClass::Owned(2)), "same_class owned different", &mut failed, &mut count);
    check(!same_class(&EntityClass::Global, &EntityClass::System), "same_class global vs system", &mut failed, &mut count);
    let s0 = assign_class(ClassSlot::Unclassified, EntityClass::Owned(1));
    let s0_dup = assign_class(s0, EntityClass::Owned(1));
    let s0_bad = assign_class(s0, EntityClass::Global);
    check(matches!(s0_dup, ClassSlot::Assigned(EntityClass::Owned(1))), "assign_class idempotent", &mut failed, &mut count);
    check(matches!(s0_bad, ClassSlot::Conflict), "assign_class conflicting -> Conflict", &mut failed, &mut count);
    check(matches!(assign_class(s0_bad, EntityClass::System), ClassSlot::Conflict), "assign_class conflict sticky", &mut failed, &mut count);
    check(matches!(class_mark(&EntityClass::Owned(3)), Mark::Owned(3)), "class_mark owned", &mut failed, &mut count);
    check(matches!(class_mark(&EntityClass::Global), Mark::Global), "class_mark global", &mut failed, &mut count);
    check(matches!(class_mark(&EntityClass::System), Mark::Global), "class_mark system", &mut failed, &mut count);

    let ok_slots = vec![
        ClassSlot::Assigned(EntityClass::Owned(1)),
        ClassSlot::Assigned(EntityClass::Global),
        ClassSlot::Assigned(EntityClass::System),
    ];
    match verify_classifications(&ok_slots) {
        Ok(ms) => check(
            ms.len() == 3
                && matches!(ms[0], Mark::Owned(1))
                && matches!(ms[1], Mark::Global)
                && matches!(ms[2], Mark::Global),
            "verify_classifications lowers exhaustive slots",
            &mut failed,
            &mut count,
        ),
        Err(_) => check(false, "verify_classifications rejected valid slots", &mut failed, &mut count),
    }
    let unclass = vec![ClassSlot::Assigned(EntityClass::Global), ClassSlot::Unclassified];
    check(
        matches!(verify_classifications(&unclass), Err(StrictRefusal::Unclassified(1))),
        "verify_classifications refuses unclassified",
        &mut failed,
        &mut count,
    );
    let conflict = vec![ClassSlot::Assigned(EntityClass::Owned(0)), ClassSlot::Conflict];
    check(
        matches!(verify_classifications(&conflict), Err(StrictRefusal::Conflict(1))),
        "verify_classifications refuses conflict",
        &mut failed,
        &mut count,
    );

    let classes = vec![EntityClass::Owned(1), EntityClass::Global, EntityClass::System];
    check(matches!(class_at(&classes, 2), Some(&EntityClass::System)) && class_at(&classes, 3).is_none(), "class_at", &mut failed, &mut count);
    check(global_read_allowed(&classes, 1).is_ok(), "global_read_allowed on Global", &mut failed, &mut count);
    check(matches!(global_read_allowed(&classes, 0), Err(Refusal::OtherTenant)), "global_read_allowed refuses Owned", &mut failed, &mut count);
    check(matches!(global_read_allowed(&classes, 2), Err(Refusal::Global)), "global_read_allowed refuses System", &mut failed, &mut count);
    check(matches!(global_read_allowed(&classes, 9), Err(Refusal::OutOfRange)), "global_read_allowed refuses missing", &mut failed, &mut count);
    check(global_write_allowed(&classes, 1, false).is_ok(), "global_write_allowed non-strict Global", &mut failed, &mut count);
    check(global_write_allowed(&classes, 1, true).is_err(), "global_write_allowed strict refuses Global", &mut failed, &mut count);
    check(global_write_allowed(&classes, 2, false).is_err(), "global_write_allowed refuses System", &mut failed, &mut count);
    check(matches!(global_write_allowed(&classes, 0, false), Err(Refusal::OtherTenant)), "global_write_allowed non-strict refuses Owned", &mut failed, &mut count);
    check(matches!(global_write_allowed(&classes, 0, true), Err(Refusal::OtherTenant)), "global_write_allowed strict refuses Owned", &mut failed, &mut count);

    if failed == 0 {
        println!("scope rule self-check: all passed ({} checks, 0 failed)", count);
    } else {
        println!("scope rule self-check: {} of {} failed", failed, count);
        std::process::exit(1);
    }
}
