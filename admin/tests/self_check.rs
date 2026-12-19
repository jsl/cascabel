//! Self-check of the pure planning core `cascabel_admin` (Rust dialect, so it has run-time
//! bounds and overflow checks the plain core does not). Counted checks; exits 1 on a failure.
//!
//! What it covers beyond the proofs: the route mapping (`derive_routes` gives each operation
//! its pages and copies its rule: tested, not proved), that the error list names every
//! problem, determinism, and an exhaustive comparison of the field and operation checks and
//! of `list_shape` with independently written references.

use cascabel_admin::*;

struct Count {
    n: usize,
    failed: Vec<String>,
}

impl Count {
    fn check(&mut self, ok: bool, what: &str) {
        self.n += 1;
        if !ok {
            self.failed.push(what.to_string());
        }
    }
}

fn fu(kind: u8, listed: bool, filter: bool, sort: bool, detail: bool, editable: bool, audit_value: bool) -> FieldUse {
    FieldUse { kind, listed, filter, sort, detail, editable, audit_value, checkbox: false }
}

/// The reference: written from the doc comments, not from the code.
fn ref_field_ok(u: &FieldUse) -> bool {
    let shown = matches!(u.kind, 0 | 1 | 2);
    let editable = matches!(u.kind, 0 | 1);
    if u.kind > 4 {
        return false;
    }
    if (u.listed || u.filter || u.sort || u.detail) && !shown {
        return false;
    }
    if u.editable && !editable {
        return false;
    }
    if u.audit_value && u.kind != 0 {
        return false;
    }
    true
}

fn rule(resource: u32, action: u32) -> RuleRef {
    RuleRef { resource, action }
}

fn op(op: u8, action: u32, field: u32) -> OpSpec {
    OpSpec { op, action, field }
}

fn sample() -> (Vec<RuleRef>, Vec<EntitySpec>, RuleRef) {
    // resource 0 (project): actions 0 view, 1 create, 2 edit, 3 delete, 4 pause, 6 export;
    // resource 1 (task): 0 view, 5 purge; resource 2 (audit) action 0.
    let declared = vec![rule(0, 0), rule(0, 1), rule(0, 2), rule(0, 3), rule(0, 4), rule(0, 6), rule(1, 0), rule(1, 5), rule(2, 0)];
    let project = EntitySpec {
        resource: 0,
        fields: vec![
            fu(KIND_PLAIN, true, false, true, true, true, true),
            fu(KIND_PLAIN, true, true, false, true, true, true),
            fu(KIND_PERSONAL, false, false, false, true, true, false),
            fu(KIND_SECRET, false, false, false, false, false, false),
            fu(KIND_DERIVED, false, false, false, true, false, false),
            fu(KIND_TENANT, false, false, false, false, false, false),
        ],
        ops: vec![op(OP_VIEW, 0, 0), op(OP_CREATE, 1, 0), op(OP_EDIT, 2, 0), op(OP_DELETE, 3, 0), op(OP_BULK_SET, 4, 1), op(OP_EXPORT, 6, 0)],
    };
    let task = EntitySpec { resource: 1, fields: vec![fu(KIND_PLAIN, true, false, false, true, true, false)], ops: vec![op(OP_VIEW, 0, 0), op(OP_BULK_DELETE, 5, 0)] };
    (declared, vec![project, task], rule(2, 0))
}

fn codes(errors: &[PlanError]) -> Vec<&'static str> {
    errors.iter().map(|e| e.code()).collect()
}

fn main() {
    let mut c = Count { n: 0, failed: Vec::new() };

    // Field checks against the reference: every kind 0..=6 and every flag combination.
    let mut agree = true;
    for kind in 0u8..7 {
        for bits in 0u32..64 {
            let u = fu(kind, bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0, bits & 16 != 0, bits & 32 != 0);
            if field_ok(&u) != ref_field_ok(&u) {
                agree = false;
            }
        }
    }
    c.check(agree, "field_ok equals the reference on all 448 combinations");
    c.check(shown_kind(KIND_PLAIN) && shown_kind(KIND_PERSONAL) && shown_kind(KIND_DERIVED) && !shown_kind(KIND_SECRET) && !shown_kind(KIND_TENANT), "shown kinds");
    c.check(editable_kind(KIND_PLAIN) && editable_kind(KIND_PERSONAL) && !editable_kind(KIND_DERIVED) && !editable_kind(KIND_SECRET) && !editable_kind(KIND_TENANT), "editable kinds");

    // The sample plans, and its routes copy each operation's rule.
    let (declared, entities, audit) = sample();
    match plan(declared.clone(), entities.clone(), audit) {
        Ok(p) => {
            c.check(true, "the sample plans");
            let routes = p.routes();
            c.check(routes.len() == 2 + 2 + 2 + 2 + 1 + 1 + 2 + 1 + 1, &format!("route count 14 (got {})", routes.len()));
            let mut mapped = true;
            for r in routes.iter() {
                if r.page == PAGE_AUDIT {
                    mapped &= r.entity == NO_ENTITY && r.rule.resource == 2 && r.rule.action == 0;
                    continue;
                }
                let e = &entities[r.entity as usize];
                let o = &e.ops[r.op as usize];
                let pages: &[u8] = match o.op {
                    OP_VIEW => &[PAGE_INDEX, PAGE_DETAIL],
                    OP_CREATE => &[PAGE_NEW, PAGE_CREATE],
                    OP_EDIT => &[PAGE_EDIT, PAGE_UPDATE],
                    OP_DELETE => &[PAGE_CONFIRM, PAGE_DELETE],
                    OP_EXPORT => &[PAGE_EXPORT],
                    _ => &[PAGE_BULK],
                };
                mapped &= r.rule.resource == e.resource && r.rule.action == o.action && pages.contains(&r.page);
            }
            c.check(mapped, "every route carries its operation's rule and one of its pages");
            let mut every_op = true;
            for (ei, e) in entities.iter().enumerate() {
                for k in 0..e.ops.len() {
                    every_op &= routes.iter().any(|r| r.entity == ei as u32 && r.op == k as u32);
                }
            }
            c.check(every_op, "every operation has a route");
            c.check(routes.iter().filter(|r| r.page == PAGE_EXPORT).count() == 1, "the export is one route");
            c.check(all_declared(p.declared(), routes), "all_declared holds on the plan");
            // Determinism: the same input gives the same routes.
            if let Ok(q) = plan(declared.clone(), entities.clone(), audit) {
                let same = q.routes().len() == routes.len()
                    && q.routes().iter().zip(routes.iter()).all(|(a, b)| a.entity == b.entity && a.op == b.op && a.page == b.page && a.rule.resource == b.rule.resource && a.rule.action == b.rule.action);
                c.check(same, "planning twice gives the same routes");
            } else {
                c.check(false, "planning twice gives the same routes");
            }
        }
        Err(e) => c.check(false, &format!("the sample plans (got {:?})", codes(&e))),
    }

    // Each refusal, with its code, and nothing else wrong.
    let refuse = |c: &mut Count, what: &str, declared: Vec<RuleRef>, entities: Vec<EntitySpec>, audit: RuleRef, want: &str| match plan(declared, entities, audit) {
        Ok(_) => c.check(false, &format!("{}: refused", what)),
        Err(e) => c.check(codes(&e).contains(&want), &format!("{}: {} (got {:?})", what, want, codes(&e))),
    };
    let edit = |f: usize, g: &dyn Fn(&mut FieldUse)| {
        let (d, mut es, a) = sample();
        g(&mut es[0].fields[f]);
        (d, es, a)
    };
    let (d, es, a) = edit(3, &|u| u.editable = true);
    refuse(&mut c, "a secret field editable", d, es, a, "admin.not_editable");
    let (d, es, a) = edit(4, &|u| u.editable = true);
    refuse(&mut c, "a derived field editable", d, es, a, "admin.not_editable");
    let (d, es, a) = edit(5, &|u| u.editable = true);
    refuse(&mut c, "a tenant field editable", d, es, a, "admin.not_editable");
    let (d, es, a) = edit(3, &|u| u.listed = true);
    refuse(&mut c, "a secret field listed", d, es, a, "admin.hidden_field");
    let (d, es, a) = edit(3, &|u| u.detail = true);
    refuse(&mut c, "a secret field shown", d, es, a, "admin.hidden_field");
    let (d, es, a) = edit(5, &|u| u.filter = true);
    refuse(&mut c, "a tenant field filtered", d, es, a, "admin.hidden_field");
    let (d, es, a) = edit(3, &|u| u.sort = true);
    refuse(&mut c, "a secret field sorted", d, es, a, "admin.hidden_field");
    let (d, es, a) = edit(2, &|u| u.audit_value = true);
    refuse(&mut c, "a personal field's values audited", d, es, a, "admin.audit_value");
    let (d, es, a) = edit(4, &|u| u.audit_value = true);
    refuse(&mut c, "a derived field's values audited", d, es, a, "admin.audit_value");
    let (d, es, a) = edit(0, &|u| u.kind = 9);
    refuse(&mut c, "an unknown kind", d, es, a, "admin.unknown_kind");
    let (d, mut es, a) = sample();
    es[0].ops[4].field = 3;
    refuse(&mut c, "a bulk change of a secret field", d, es, a, "admin.bad_bulk_field");
    let (d, mut es, a) = sample();
    es[0].ops[4].field = 77;
    refuse(&mut c, "a bulk change of a missing field", d, es, a, "admin.bad_bulk_field");
    let (d, mut es, a) = sample();
    es[0].ops.push(op(OP_EDIT, 2, 0));
    refuse(&mut c, "Edit declared twice", d, es, a, "admin.duplicate_op");
    let (d, mut es, a) = sample();
    es[1].ops.push(op(OP_BULK_SET, 5, 0));
    refuse(&mut c, "two bulk actions with one name", d, es, a, "admin.duplicate_op");
    let (d, mut es, a) = sample();
    es[0].ops.push(op(OP_EXPORT, 6, 0));
    refuse(&mut c, "Export declared twice", d, es, a, "admin.duplicate_op");
    let (mut d, es, a) = sample();
    d.retain(|r| !(r.resource == 0 && r.action == 6));
    refuse(&mut c, "the export rule not declared", d, es, a, "admin.undeclared_rule");
    let (d, mut es, a) = sample();
    es[1].ops.push(op(OP_EXPORT, 5, 0));
    es[1].ops.push(op(OP_BULK_DELETE, 7, 0));
    match plan(d.iter().cloned().chain([rule(1, 7)]).collect(), es, a) {
        Ok(_) => c.check(true, "an export and a bulk action do not clash"),
        Err(e) => c.check(false, &format!("an export and a bulk action do not clash ({:?})", codes(&e))),
    }
    let (d, mut es, a) = sample();
    es[0].ops.remove(0);
    refuse(&mut c, "no View", d, es, a, "admin.no_view");
    let (d, mut es, a) = sample();
    es[0].ops.push(op(9, 0, 0));
    refuse(&mut c, "an unknown operation", d, es, a, "admin.unknown_op");
    let (mut d, es, a) = sample();
    d.retain(|r| !(r.resource == 0 && r.action == 3));
    refuse(&mut c, "the delete rule not declared", d, es, a, "admin.undeclared_rule");
    let (mut d, es, a) = sample();
    d.retain(|r| r.resource != 1);
    refuse(&mut c, "a rule on another resource does not count", d, es, a, "admin.undeclared_rule");
    let (d, es, _) = sample();
    refuse(&mut c, "the audit rule not declared", d, es, rule(2, 9), "admin.undeclared_audit_rule");
    let (d, mut es, a) = sample();
    for _ in 0..65 {
        es.push(es[1].clone());
    }
    refuse(&mut c, "more than 64 entities", d, es, a, "admin.too_large");
    let (d, mut es, a) = sample();
    for k in 0..40 {
        es[1].ops.push(op(OP_BULK_DELETE, 100 + k, 0));
    }
    refuse(&mut c, "more than 32 operations", d, es, a, "admin.too_large");
    // Every problem at once.
    let (mut d, mut es, a) = sample();
    es[0].fields[3].editable = true;
    es[0].fields[2].audit_value = true;
    d.retain(|r| !(r.resource == 0 && r.action == 3));
    match plan(d, es, a) {
        Err(e) => c.check(codes(&e) == vec!["admin.audit_value", "admin.not_editable", "admin.undeclared_rule"], &format!("three problems, all reported in order ({:?})", codes(&e))),
        Ok(_) => c.check(false, "three problems, all reported"),
    }
    // An empty back office plans: only the audit page.
    match plan(vec![rule(2, 0)], Vec::new(), rule(2, 0)) {
        Ok(p) => c.check(p.routes().len() == 1 && p.routes()[0].page == PAGE_AUDIT, "no entities: only the audit route"),
        Err(_) => c.check(false, "no entities: only the audit route"),
    }

    // The list shape, against a reference written from its doc comment, on every kind and flag
    // combination of a two-field entity.
    let (_, es, _) = sample();
    let f = es[0].fields.as_slice();
    c.check(editable_at(f, 0) && editable_at(f, 2) && !editable_at(f, 3) && !editable_at(f, 4) && !editable_at(f, 6), "editable_at");
    let shape = list_shape(f);
    c.check(shape.columns == vec![0, 1] && shape.filters == vec![1] && shape.sorts == vec![0] && shape.hidden == vec![3, 5], "list_shape of the sample");
    let reference = |fs: &[FieldUse], p: &dyn Fn(&FieldUse) -> bool| -> Vec<usize> { fs.iter().enumerate().filter(|(_, u)| p(u)).map(|(i, _)| i).collect() };
    let shown = |u: &FieldUse| u.kind <= 2;
    let mut agree = true;
    for k1 in 0u8..5 {
        for k2 in 0u8..5 {
            for bits in 0u32..64 {
                let fs = vec![fu(k1, bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, false, false, false), fu(k2, bits & 8 != 0, bits & 16 != 0, bits & 32 != 0, false, false, false)];
                let sh = list_shape(&fs);
                agree &= sh.columns == reference(&fs, &|u| u.listed && shown(u))
                    && sh.filters == reference(&fs, &|u| u.filter && shown(u))
                    && sh.sorts == reference(&fs, &|u| u.sort && shown(u))
                    && sh.hidden == reference(&fs, &|u| !shown(u));
            }
        }
    }
    c.check(agree, "list_shape equals the reference on 1600 two-field entities");
    c.check(PAGE_SIZE == 25 && MAX_PAGE_SIZE == 100, "index pages: 25 rows by default, at most 100");

    // Checkboxes left out of a submitted form, against a reference written from the doc
    // comment: an editable checkbox field of an editable kind whose key was not sent.
    let mut agree = true;
    let mut cases = 0usize;
    for k1 in 0u8..5 {
        for k2 in 0u8..5 {
            for bits in 0u32..16 {
                for sent_bits in 0u32..8 {
                    let mut a = fu(k1, false, false, false, false, bits & 1 != 0, false);
                    a.checkbox = bits & 2 != 0;
                    let mut b = fu(k2, false, false, false, false, bits & 4 != 0, false);
                    b.checkbox = bits & 8 != 0;
                    let fs = vec![a, b];
                    // Sent keys may name a field twice, or a field past the end (index 2).
                    let sent: Vec<usize> = [(1u32, 0usize), (2, 1), (4, 2)].iter().filter(|(m, _)| sent_bits & m != 0).map(|(_, i)| *i).chain(if sent_bits == 7 { vec![0] } else { vec![] }).collect();
                    let expect: Vec<usize> = fs.iter().enumerate().filter(|(i, u)| u.checkbox && u.editable && u.kind <= 1 && !sent.contains(i)).map(|(i, _)| i).collect();
                    agree &= unchecked_boxes(&fs, &sent) == expect;
                    cases += 1;
                }
            }
        }
    }
    c.check(agree, &format!("unchecked_boxes equals the reference on {} two-field forms", cases));
    let mut boxes = vec![fu(0, false, false, false, false, true, false), fu(0, false, false, false, false, true, false), fu(3, false, false, false, false, true, false)];
    for u in boxes.iter_mut() {
        u.checkbox = true;
    }
    c.check(unchecked_boxes(&boxes, &[]) == vec![0, 1], "no key sent: every editable box reads false (a secret one is never a box)");
    c.check(unchecked_boxes(&boxes, &[1]) == vec![0] && unchecked_boxes(&boxes, &[0, 1]).is_empty(), "a sent box is never filled in (its own value is cast)");
    c.check(is_sent(&[3, 1], 1) && !is_sent(&[3, 1], 2) && !is_sent(&[], 0), "is_sent");

    for f in c.failed.iter() {
        println!("FAIL {}", f);
    }
    println!("admin_check: {} checks, {} failed", c.n, c.failed.len());
    std::process::exit(if c.failed.is_empty() { 0 } else { 1 });
}
