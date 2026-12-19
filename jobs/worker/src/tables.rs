//! The job tables: three entities the app appends to its own schema's entities, so that a
//! job row and the business row it belongs to live in one database and one transaction.

use cascabel_jobs::{JobError, MAX_ATTEMPTS, MAX_NAME_BYTES, MAX_PAYLOAD_BYTES, MAX_TIME_MS};
use db_schema::{entity_def_eq, Check, CmpOp, EntityDef, FieldDef, FieldType, NamedCheck, OnDelete, Operand, Schema, UniqueDef, Value};

/// Entity names, fixed so that `Tables::locate` finds them in any app's schema.
pub const JOB: &str = "cascabel_job";
pub const JOB_UNIQUE: &str = "cascabel_job_unique";
pub const JOB_TICK: &str = "cascabel_job_tick";

// Fields of `cascabel_job`.
pub(crate) const KIND: usize = 0;
pub(crate) const PAYLOAD: usize = 1;
pub(crate) const STATE: usize = 2;
pub(crate) const ATTEMPTS: usize = 3;
pub(crate) const MAX: usize = 4;
pub(crate) const RUN_AT: usize = 5;
pub(crate) const LEASE_UNTIL: usize = 6;
pub(crate) const ENQUEUED_AT: usize = 7;
pub(crate) const LAST_CODE: usize = 8;
// Fields of `cascabel_job_unique` and `cascabel_job_tick`.
pub(crate) const U_KIND: usize = 0;
pub(crate) const U_KEY: usize = 1;
pub(crate) const U_JOB: usize = 2;
pub(crate) const T_ENTRY: usize = 0;
pub(crate) const T_TICK: usize = 1;
pub(crate) const T_JOB: usize = 2;

/// The state names stored in the `state` column, by state code.
pub(crate) const STATE_NAMES: [&str; 4] = ["ready", "claimed", "done", "dead"];

fn field(name: &str, ty: FieldType, default: Option<Value>) -> FieldDef {
    FieldDef { name: String::from(name), ty, nullable: false, default }
}

fn time(name: &str) -> FieldDef {
    field(name, FieldType::Int { min: 0, max: MAX_TIME_MS as i64 }, Some(Value::Int(0)))
}

fn name_text(name: &str) -> FieldDef {
    field(name, FieldType::Text { min_len: 1, max_len: MAX_NAME_BYTES }, None)
}

/// The three entities, in this order: jobs, unique keys of pending jobs, fired ticks.
pub fn entities() -> Vec<EntityDef> {
    let states: Vec<String> = STATE_NAMES.iter().map(|s| String::from(*s)).collect();
    let job = EntityDef {
        name: String::from(JOB),
        fields: vec![
            name_text("kind"),
            field("payload", FieldType::Blob { max_len: MAX_PAYLOAD_BYTES }, None),
            field("state", FieldType::Enum { names: states }, None),
            field("attempts", FieldType::Int { min: 0, max: MAX_ATTEMPTS as i64 }, None),
            field("max_attempts", FieldType::Int { min: 1, max: MAX_ATTEMPTS as i64 }, None),
            time("run_at"),
            time("lease_until"),
            time("enqueued_at"),
            field("last_code", FieldType::Text { min_len: 0, max_len: 32 }, Some(Value::Text(String::new()))),
        ],
        uniques: Vec::new(),
        checks: vec![NamedCheck {
            name: String::from("attempts_within_max"),
            check: Check::Cmp { left: Operand::Field(ATTEMPTS), op: CmpOp::Le, right: Operand::Field(MAX) },
        }],
    };
    let unique = EntityDef {
        name: String::from(JOB_UNIQUE),
        fields: vec![
            name_text("kind"),
            // The payload as lowercase hex (a unique field may not be a blob).
            field("key", FieldType::Text { min_len: 0, max_len: 2 * MAX_PAYLOAD_BYTES }, None),
            field("job", FieldType::Ref { entity: String::from(JOB), on_delete: OnDelete::Cascade }, None),
        ],
        uniques: vec![UniqueDef { name: String::from("kind_key"), fields: vec![U_KIND, U_KEY] }],
        checks: Vec::new(),
    };
    let tick = EntityDef {
        name: String::from(JOB_TICK),
        fields: vec![
            name_text("entry"),
            time("tick"),
            field("job", FieldType::Ref { entity: String::from(JOB), on_delete: OnDelete::Cascade }, None),
        ],
        uniques: vec![UniqueDef { name: String::from("entry_tick"), fields: vec![T_ENTRY, T_TICK] }],
        checks: Vec::new(),
    };
    vec![job, unique, tick]
}

/// Where the three entities are in the app's schema.
#[derive(Clone, Copy)]
pub(crate) struct Tables {
    pub job: usize,
    pub unique: usize,
    pub tick: usize,
}

impl Tables {
    /// Finds the entities by name and checks each is exactly what `entities()` defines.
    pub fn locate(schema: &Schema) -> Result<Tables, JobError> {
        let wanted = entities();
        let mut found: Vec<usize> = Vec::new();
        for def in wanted.iter() {
            let index = match schema.find(&def.name) {
                Some(i) => i,
                None => return Err(JobError::TablesMissing),
            };
            match schema.entity(index) {
                Some(have) if entity_def_eq(have, def) => found.push(index),
                _ => return Err(JobError::TablesMissing),
            }
        }
        Ok(Tables { job: found[0], unique: found[1], tick: found[2] })
    }
}
