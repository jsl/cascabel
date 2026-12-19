//! Server glue (DESIGN-SERVER-CALLS.md §8.5), in the Rust dialect: run-time checked, so
//! nothing here can read out of bounds or overflow silently. It sees request data only
//! after the framework validated it against the procedure's argument shape (§5.1 step 5),
//! and it re-validates everything through db_schema's `Changeset`: the client check is a
//! convenience, `validate` is the server's whole answer.

use std::sync::Arc;

use cascabel::{codec, Issue, ProcError, Procedure, WriteProc};
use client_expr::wire::Record;
use client_expr::Value;
use db_schema::{Changeset, EntityDef, IssueCode, Row, Target, ValidRow};

use crate::plan::{args_shape, code_name, message, proc_name, result_shape, FormPlan, Widget};

fn text_of(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

/// `Procedure::write(name, codec::record(args_shape), codec::record(result_shape))`.
///
/// DEVIATION from §8.5 (`form_proc(plan)`): `Procedure::write` takes a `&'static str`, and
/// Rattle's standard library has no safe way to make one at run time (no `Box::leak`/
/// `String::leak`). The caller passes the literal name; it must equal `proc_name(plan)`
/// (`<entity>_create`/`<entity>_update`), and a mismatch panics at start-up, like a bad
/// `codec::shape`.
pub fn form_proc(plan: &FormPlan, name: &'static str) -> WriteProc<Record, Record> {
    if name.as_bytes() != proc_name(plan).as_bytes() {
        panic!("form_proc: name {:?} is not the plan's procedure name {:?}", name, text_of(proc_name(plan).as_bytes()));
    }
    Procedure::write(name, codec::record(args_shape(plan)), codec::record(result_shape()))
}

/// The argument position of plan field `k` (an Update plan's record starts with `id`).
fn arg_index(plan: &FormPlan, k: usize) -> usize {
    if plan.is_update() { k + 1 } else { k }
}

/// `(entity field name, text)` per plan field, for `Changeset::cast_form`. A checkbox gives
/// "true"/"false"; every other widget's value is the text the client sent.
pub fn pairs(plan: &FormPlan, args: &Record) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (k, f) in plan.fields().iter().enumerate() {
        let i = arg_index(plan, k);
        let text = match f.widget {
            Widget::Checkbox => (if args.bool(i) { "true" } else { "false" }).to_string(),
            _ => text_of(args.str(i)),
        };
        out.push((text_of(f.name.as_bytes()), text));
    }
    out
}

/// The row id an Update form edits; 0 for a Create plan.
pub fn update_id(plan: &FormPlan, args: &Record) -> i64 {
    if plan.is_update() { args.int(0) } else { 0 }
}

/// `Changeset::for_insert` (base None) or `for_update`, then `cast_form(pairs,
/// plan.field_indices())`, then `validate()`. Issues come back as `ProcError::Invalid` in
/// the form's slots: a form field's issue under its name, an issue of a field the form does
/// not show on the base line (prefixed with the field's name), entity checks on the base line.
pub fn validate(def: &Arc<EntityDef>, plan: &FormPlan, args: &Record, base: Option<&Row>) -> Result<ValidRow, ProcError> {
    let cs = match base {
        None => Changeset::for_insert(def),
        Some(row) => Changeset::for_update(row),
    };
    validate_changeset(def, plan, args, cs)
}

/// `validate` starting from a changeset the caller made: a tenant table's `for_insert`,
/// which already holds the account and owner that the form does not show.
pub fn validate_changeset(def: &Arc<EntityDef>, plan: &FormPlan, args: &Record, cs: Changeset) -> Result<ValidRow, ProcError> {
    let mut cs = cs;
    cs.cast_form(&pairs(plan, args), &plan.field_indices());
    match cs.validate() {
        Ok(row) => Ok(row),
        Err(issues) => {
            let shown = plan.field_indices();
            let mut out = Vec::new();
            for (raw, mapped) in issues.iter().zip(issues_of(def, &issues).into_iter()) {
                match raw.target {
                    Target::Field(i) if !shown.contains(&i) => out.push(Issue {
                        field: String::new(),
                        code: mapped.code,
                        message: format!("{}: {}", mapped.field, mapped.message),
                    }),
                    _ => out.push(mapped),
                }
            }
            Err(ProcError::Invalid(out))
        }
    }
}

/// The form's fields cast onto `cs`, unvalidated: for a tenant table's `edit`, which
/// validates in its own transaction.
pub fn cast(plan: &FormPlan, args: &Record, cs: Changeset) -> Changeset {
    let mut cs = cs;
    cs.cast_form(&pairs(plan, args), &plan.field_indices());
    cs
}

/// `Field(i)` → the field's name; `Base` → ""; `code_name`; `message` (the client's text).
pub fn issues_of(def: &EntityDef, issues: &[db_schema::Issue]) -> Vec<Issue> {
    let mut out = Vec::new();
    for i in issues.iter() {
        let field = match i.target {
            Target::Field(k) => match def.fields.get(k) {
                Some(f) => f.name.clone(),
                None => String::new(),
            },
            Target::Base => String::new(),
        };
        out.push(Issue { field, code: text_of(code_name(i.code)), message: text_of(message(i.code)) });
    }
    out
}

/// One issue for what only the database knows (`NotUnique`, `MissingRef`): shown under `field`.
pub fn issue(field: &str, code: IssueCode) -> ProcError {
    ProcError::invalid(field, &text_of(code_name(code)), &text_of(message(code)))
}

/// The result record `{id}`; `Internal` for an id outside `1..=MAX_INT`.
pub fn saved(id: i64) -> Result<Record, ProcError> {
    match Record::new(&result_shape(), vec![Value::Int(id)]) {
        Ok(r) => Ok(r),
        Err(_) => Err(ProcError::Internal(format!("saved: id {} outside the result shape", id))),
    }
}
