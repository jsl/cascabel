# cascabel-db: design
A schema-driven persistence library for Rattle. One entity definition, written as an ordinary value, drives table DDL
with CHECK constraints, parameterised queries, validation, and form and JSON codecs. SQLite is the first backend,
PostgreSQL the second (section 10, decision of 2026-12-19); a pure in-memory backend is the reference semantics.

This is the contract between four crates that are implemented in parallel. Type definitions and signatures in fenced
blocks are **normative**: copy them verbatim (adding the derive lines of section 2). Where a body is not specified,
the prose and tables are the specification. If something cannot be implemented as written, implement the nearest
thing, keep the names, and record it in the crate's `README.md` under "Deviations from DESIGN.md".

## 0. Status of the claims in this document
See the [verified build](../docs/guarantees.md) and [SQLite trust boundary](../docs/sqlite-verification.md)
for current results. Early experiments in this design record predate the verified targets.

- Checked while writing this, with `rustc 1.98.1`: a Rust 2024 `unsafe extern "C"` block declaring `sqlite3_*`
  functions links against `/usr/lib/x86_64-linux-gnu/libsqlite3.so.0` (SQLite 3.45.1) with `-C link-arg=<that path>`
  and runs, and `length(CAST(?1 AS BLOB))` returns the UTF-8 byte length of a bound text. Nothing else was run.
- The proof checker `$RATTLE_CHECKOUT/build/cargo/release/antt` exists and can type-check spec files that
  import only AnTT's own libraries.

## 1. Repository layout and dependency order
```
$CASCABEL_ROOT/
  DESIGN.md
  schema/    crate db_schema   plain Rattle (.rt) with contracts; specs/ and proofs/ in AnTT
  query/     crate db_query    plain Rattle core (.rt) + Rust-dialect modules (.rs); specs/, proofs/
  sqlite/    crate db_sqlite   Rust dialect (.rs): in-memory backend + SQLite FFI backend
  runtime/   crate db_runtime  Rust dialect (.rs): pool, queues, tickets, transactions
each crate:
  src/lib.rt | src/lib.rs      root (lib.rt for schema and query, lib.rs for sqlite and runtime)
  src/selfcheck.rs             pub fn self_check() -> Vec<String>   (one line per FAILED check)
  check/src/main.rs            binary: runs self_check, prints the result line, exits 0 or 1
  specs/Lib.antt, proofs/{Lib,Invariants,SpecFacts}.antt            (schema and query only)
  scripts/                     section 8
  BUILD.bazel                  rattle_library rule, as $CASCABEL_ROOT/core/BUILD.bazel
  README.md                    purpose, status (what was run with what), deviations
root (added at integration):
  README.md, MODULE.bazel, .gitignore
  build.sh                     rattle build --unproved of the crates or the example
  check-with-rustc.sh          the whole-workspace proxy check: every self-check, the runtime integration, the
                               example, and the antt spec checks
  examples/notes/              the end-to-end example over MemBackend and SQLite (Rust dialect)
```

Dependency order: `db_schema` ← `db_query` ← { `db_sqlite`, `db_runtime` }. `db_sqlite` and `db_runtime` do not depend
on each other; an application joins them. `db_schema` depends only on `core` and `std`. No crate may mention any
product or application. Scratch and build output go only under `$CASCABEL_SCRATCH/db/<crate>/`; never under `/tmp`
or inside `$RATTLE_CHECKOUT/..`.

## 2. Conventions
- **Names.** Types `UpperCamel`, functions `snake_case`, constants `UPPER_SNAKE`. A field is a `usize` index into
  `EntityDef::fields`; an entity is a `usize` index into the schema.
- **Dialects.** A `.rt` file is plain Rattle: `+`, `-`, `*`, `[i]` and `as` are proof obligations, so prefer `for x in
  xs`, `.get(i)`, `checked_add`, `saturating_sub`, `try_from`. A `.rs` file is the Rust dialect: no contracts, no
  `ghost`, no `#[total]`.
- **Derives (omitted from the blocks below).** In `.rt` files every struct and enum has `#[derive(Drop, Clone)]`; a
  fieldless enum has `#[derive(Drop, Clone, Copy, PartialEq, Eq)]`. In `.rs` files the same without `Drop`. Nothing
  holding an `f64` derives `PartialEq` (use `value_eq`). No `Debug` derives in `.rt` files. The recursive types
  `Check` and `Filter` will need a drop measure in `proofs/Invariants.antt` (drafted only).
- **Text.** `String`/`&str`; contracts see lists of bytes. All lengths are **byte** lengths. SQL and JSON are built
  with `push_str`/`push`; no `format!` in `.rt` files.
- **Tests** compare with `value_eq`, `row_eq`, `matches!`, or on rendered strings.
- **Self-check line.** `check` prints exactly `self-check: all passed (N checks)` and exits 0, or prints each failure,
  then `self-check: F of N failed`, and calls `std::process::exit(1)`. `fn main()` returns `()`, which compiles as
  both Rust and the Rust dialect.
- **Honesty.** Each README says what was compiled or run and with what (Rattle compiler, rustc proxy, antt) and what
  was not. Rattle-level proofs are "drafted, not checked" unless a tool checked them.

## 3. The worked example: notes with tags
Defined once in `db_schema::example` and used by every crate's docs and tests.

| Entity | Field (index) | Type | Null | Default |
|---|---|---|---|---|
| `tag` (0) | `name` (0) | `Text{1,40}` | no | |
| `note` (1) | `title` (0) | `Text{1,120}` | no | |
| | `body` (1) | `Text{0,10000}` | no | `""` |
| | `priority` (2) | `Int{1,5}` | no | `3` |
| | `pinned` (3) | `Bool` | no | `0` |
| | `status` (4) | `Enum[draft, published, archived]` | no | `draft` |
| | `created_day` (5) | `Int{0,100000}` | no | |
| | `due_day` (6) | `Int{0,100000}` | yes | |
| | `author` (7) | `Blob{64}` | yes | |
| `note_tag` (2) | `note` (0) | `Ref{note, Cascade}` | no | |
| | `tag` (1) | `Ref{tag, Restrict}` | no | |

- Uniques: `tag.name` (named `name`), `note.title` (named `title`), `note_tag.(note, tag)` (`pair`).
- Entity check on `note`, named `due_after_created`: `Cmp{Field(6), Ge, Field(5)}`. With a null `due_day` it is
  unknown, so it passes (4.3).
- Store-level rule (5.5), named `at_most_three_pinned`: `count(note where pinned = 1) <= 3`.

```rattle
// db_schema::example
pub const TAG: usize = 0;  pub const NOTE: usize = 1;  pub const NOTE_TAG: usize = 2;
pub const TAG_NAME: usize = 0;
pub const NOTE_TITLE: usize = 0;  pub const NOTE_BODY: usize = 1;  pub const NOTE_PRIORITY: usize = 2;
pub const NOTE_PINNED: usize = 3;  pub const NOTE_STATUS: usize = 4;  pub const NOTE_CREATED_DAY: usize = 5;
pub const NOTE_DUE_DAY: usize = 6;  pub const NOTE_AUTHOR: usize = 7;
pub const NOTE_TAG_NOTE: usize = 0;  pub const NOTE_TAG_TAG: usize = 1;
pub fn schema() -> Schema;                 // the table above; never fails
pub struct Note { row: Row }               // the typed accessor pattern, 4.5
```

## 4. Crate `db_schema` (`schema/`, plain Rattle)
Modules: `value.rt`, `def.rt` (field, entity, schema, well-formedness, names, encode/decode), `check.rt`, `row.rt`,
`changeset.rt`, `form.rt`, `json.rt`, `example.rt`, `selfcheck.rs`. The root re-exports every public item, so users
write `db_schema::Value`.

### 4.1 Values
```rattle
/// SQLite's five storage classes. Bool is Int 0/1, Enum is Text, Ref is Int.
pub enum Value { Null, Int(i64), Real(f64), Text(String), Blob(Vec<u8>) }
pub enum ColumnType { Integer, Real, Text, Blob }
pub fn value_eq(a: &Value, b: &Value) -> bool;         // Real compares by to_bits; Null == Null
pub fn values_eq(a: &[Value], b: &[Value]) -> bool;
pub fn value_type(v: &Value) -> Option<ColumnType>;    // None for Null
```

`db_schema` does no arithmetic on an `f64`: `Real` is carried, compared by bits, and tested for NaN with `x != x`
only.

### 4.2 Field, entity, schema
```rattle
pub const MAX_NAME_BYTES: usize = 48;
pub const MAX_FIELDS: usize = 64;
pub const MAX_ENTITIES: usize = 256;
pub const MIN_INT: i64 = -9223372036854775807;   // i64::MIN is excluded: SQL cannot spell it
pub enum OnDelete { Restrict, Cascade, SetNull }
pub enum FieldType {
    Int { min: i64, max: i64 },
    Bool,
    Real,
    Text { min_len: usize, max_len: usize },
    Blob { max_len: usize },
    Enum { names: Vec<String> },
    Ref { entity: String, on_delete: OnDelete },
}
pub struct FieldDef { pub name: String, pub ty: FieldType, pub nullable: bool, pub default: Option<Value> }
pub struct UniqueDef { pub name: String, pub fields: Vec<usize> }
pub struct NamedCheck { pub name: String, pub check: Check }
pub struct EntityDef {
    pub name: String,
    pub fields: Vec<FieldDef>,
    pub uniques: Vec<UniqueDef>,
    pub checks: Vec<NamedCheck>,
}
pub struct SchemaIssue { pub entity: String, pub item: String, pub message: String }
/// Well-formed by construction: the only constructors are `new`, `empty` and `decode`.
pub struct Schema {
    entities: Vec<Arc<EntityDef>>,
    ghost wf: { specs.schema_wf entities },
}
impl Schema {
    pub fn new(entities: Vec<EntityDef>) -> Result<Schema, Vec<SchemaIssue>>;
    pub fn empty() -> Schema;
    pub fn len(&self) -> usize;
    pub fn entity(&self, index: usize) -> Option<&Arc<EntityDef>>;
    pub fn find(&self, name: &str) -> Option<usize>;
    pub fn ref_target(&self, entity: usize, field: usize) -> Option<usize>;  // Some for Ref fields
    pub fn encode(&self) -> String;                                          // canonical text
    pub fn decode(text: &str) -> Result<Schema, Vec<SchemaIssue>>;
}
pub fn column_type(ty: &FieldType) -> ColumnType;
pub fn field_index(def: &EntityDef, name: &str) -> Option<usize>;
pub fn is_identifier(name: &str) -> bool;       // [a-z][a-z0-9_]*, 1..=MAX_NAME_BYTES bytes
pub fn is_safe_text(text: &str) -> bool;        // only [A-Za-z0-9 _.-]; may be empty
pub fn field_check_name(def: &EntityDef, field: usize) -> String;    // "cf_<entity>_<field>"
pub fn entity_check_name(def: &EntityDef, check: usize) -> String;   // "ck_<entity>_<check name>"
pub fn unique_index_name(def: &EntityDef, unique: usize) -> String;  // "uq_<entity>_<unique name>"
pub fn ref_index_name(def: &EntityDef, field: usize) -> String;      // "ix_<entity>_<field>"
```

Every entity has an implicit surrogate key `id: i64 >= 1` that is **not** in `fields`.

**Well-formedness** (`Schema::new` reports every violation):
- entity, field, unique and check names satisfy `is_identifier` and are unique in their scope; no entity name starts
  with `sqlite_` or `_cascabel`; no field is named `id`;
- `1 <= fields.len() <= MAX_FIELDS`, `entities.len() <= MAX_ENTITIES`;
- `Int`: `MIN_INT <= min <= max`. `Text`: `min_len <= max_len`. `Enum`: 1..=64 distinct names, each `is_identifier`.
  `Ref`: names an entity of this schema (self-reference allowed); `SetNull` requires `nullable`;
- a default conforms to its field (4.3), is never `Null`, `Real` or `Blob`, and a `Text` default satisfies
  `is_safe_text`;
- a unique has 1..=8 distinct in-range fields, none nullable, none `Real` or `Blob`;
- a check is well-typed: `Operand::Field(i)` names an `Int`, `Bool` or `Ref` field, `Operand::Len(i)` a `Text` or
  `Blob` field, `IsNull(i)` any field; nesting depth at most 8.

`encode` is canonical (equal schemas give equal text) and `decode(encode(s))` equals `s`. The format is private to
`db_schema`; other crates treat it as opaque text.

### 4.3 Field semantics (normative for validation, DDL and the in-memory backend)
| Type | A non-null value conforms when | Column | CHECK body (`c` is the quoted column) |
|---|---|---|---|
| `Int{min,max}` | `Int(v)`, `min <= v <= max` | `INTEGER` | `c BETWEEN min AND max` |
| `Bool` | `Int(0)` or `Int(1)` | `INTEGER` | `c IN (0, 1)` |
| `Real` | `Real(x)`, `x` not NaN | `REAL` | none |
| `Text{a,b}` | `Text(s)`, `a <= s.len() <= b` | `TEXT` | `length(CAST(c AS BLOB)) BETWEEN a AND b` |
| `Blob{m}` | `Blob(b)`, `b.len() <= m` | `BLOB` | `length(c) <= m` |
| `Enum{names}` | `Text(s)`, `s` in `names` | `TEXT` | `c IN ('n1', 'n2', ...)` |
| `Ref{..}` | `Int(v)`, `v >= 1` | `INTEGER` | `c >= 1`, plus a `REFERENCES` clause |

`Null` conforms exactly when the field is nullable. A CHECK passes when it is true or unknown, so the same body serves
nullable columns. Tables are `STRICT`, so the column type enforces the class.

```rattle
pub enum CmpOp { Eq, Ne, Lt, Le, Gt, Ge }
pub enum Operand { Field(usize), Len(usize), Int(i64) }
pub enum Check {
    Cmp { left: Operand, op: CmpOp, right: Operand },
    IsNull(usize),
    And(Vec<Check>),
    Or(Vec<Check>),
    Not(Box<Check>),
}
/// SQL three-valued evaluation over a row's values. None is "unknown".
pub fn check_eval(check: &Check, values: &[Value]) -> Option<bool>;
/// A CHECK constraint holds unless it evaluates to false.
pub fn check_holds(check: &Check, values: &[Value]) -> bool;
pub fn field_conforms(field: &FieldDef, value: &Value) -> bool;
/// `values.len() == def.fields.len()`, every field conforms and every entity check holds.
pub fn conforms(def: &EntityDef, values: &[Value]) -> bool;
```

Three-valued rules: an operand over a `Null` field is unknown; `Cmp` with an unknown side is unknown; `And` is false
if any part is false, else unknown if any is unknown; `Or` is true if any part is true, else unknown if any is
unknown; `Not` keeps unknown; `IsNull` is never unknown; empty `And` is true and empty `Or` is false. `Len` is the
byte length.

### 4.4 Rows and validation
```rattle
/// A stored row. Only `row_check` makes one, so holding a Row is holding the invariant.
pub struct Row {
    def: Arc<EntityDef>,
    id: i64,
    values: Vec<Value>,
    ghost conforms: { specs.conforms def values × pos 1 ≤ℤ id },
}
/// Re-establishes the invariant for values read from anywhere (a backend, a test).
pub fn row_check(def: &Arc<EntityDef>, id: i64, values: Vec<Value>) -> Result<Row, Vec<Issue>>;
pub fn row_eq(a: &Row, b: &Row) -> bool;       // same entity name, id and values
impl Row {
    pub fn def(&self) -> &Arc<EntityDef>;
    pub fn id(&self) -> i64;
    pub fn values(&self) -> &[Value];
    pub fn get(&self, field: usize) -> Option<&Value>;
    pub fn is_null(&self, field: usize) -> bool;
    // Typed reads. Precondition (a `requires` over the field's type): the field has this type and
    // is not nullable. If an unproved caller breaks it, the result is 0, false, 0.0, "" or &[].
    pub fn int(&self, field: usize) -> i64;        // Int and Ref fields
    pub fn boolean(&self, field: usize) -> bool;
    pub fn real(&self, field: usize) -> f64;
    pub fn text(&self, field: usize) -> &str;      // Text and Enum fields
    pub fn blob(&self, field: usize) -> &[u8];
    // Nullable reads `opt_int`, `opt_boolean`, `opt_real`, `opt_text`, `opt_blob`: the same
    // signatures returning Option<..>; None for Null (and for a broken precondition).
}
pub enum IssueCode {
    Required, WrongType, TooSmall, TooLarge, TooShort, TooLong, NotInEnum, NotANumber,
    CheckFailed, UnknownField, NotAllowed, Malformed, Duplicate, Unsupported,
    NotUnique, MissingRef, StillReferenced,
}
pub enum Target { Field(usize), Base }        // Base: the entity as a whole
pub struct Issue { pub target: Target, pub code: IssueCode, pub detail: String }
pub enum Change { Keep, Set(Value) }
/// An Ecto-style changeset: pending changes plus the issues found so far.
pub struct Changeset { def: Arc<EntityDef>, base: Option<Row>, changes: Vec<Change>, issues: Vec<Issue> }
/// The witness that a write is valid. Only `Changeset::validate` makes one.
pub struct ValidRow {
    def: Arc<EntityDef>,
    id: Option<i64>,              // None: insert. Some: update of that row.
    values: Vec<Value>,
    ghost conforms: { specs.conforms def values },
}
impl Changeset {
    pub fn for_insert(def: &Arc<EntityDef>) -> Changeset;
    pub fn for_update(row: &Row) -> Changeset;
    /// Trusted, internal data (Ecto's `change`). An out-of-range field adds an UnknownField issue.
    pub fn put(&mut self, field: usize, value: Value);
    /// External text input (Ecto's `cast`): only `allowed` fields are read, each parsed with
    /// `parse_field`. A pair naming a field outside `allowed` adds NotAllowed; an unknown name
    /// adds UnknownField on Base with the name in `detail`.
    pub fn cast_form(&mut self, pairs: &[(String, String)], allowed: &[usize]);
    pub fn cast_json(&mut self, json: &[u8], allowed: &[usize]);
    pub fn issues(&self) -> &[Issue];
    /// Applies defaults (insert) or the base row (update), then checks every field and every
    /// entity check. All issues are reported, not just the first.
    pub fn validate(self) -> Result<ValidRow, Vec<Issue>>;
}
impl ValidRow {
    pub fn def(&self) -> &Arc<EntityDef>;
    pub fn id(&self) -> Option<i64>;
    pub fn values(&self) -> &[Value];
}
```

`detail` holds a check name for `CheckFailed`, a unique name for `NotUnique`, an input key for `UnknownField`,
otherwise `""`. The last three `IssueCode`s are never produced by `db_schema`; `db_query` produces them when it maps a
backend constraint error (5.5).

There is **no bypass**: no public function builds a `Row` or `ValidRow` without checking, and no store function
accepts unvalidated values.

### 4.5 Typed accessors
No code generation exists, so a per-entity wrapper is written by hand over the index constants:

```rattle
impl Note {
    pub fn from_row(row: Row) -> Option<Note>;         // None unless row.def().name == "note"
    pub fn id(&self) -> i64;
    pub fn title(&self) -> &str;                       // self.row.text(NOTE_TITLE)
    pub fn priority(&self) -> i64;
    pub fn pinned(&self) -> bool;
    pub fn due_day(&self) -> Option<i64>;              // self.row.opt_int(NOTE_DUE_DAY)
    pub fn row(&self) -> &Row;
}
```

`from_row` is where the wrapper's own ghost invariant is established (the row's entity is `note`, so each accessor's
precondition follows from `conforms`). A `macro_rules!` that writes such wrappers is a stretch goal.

### 4.6 Form and JSON codecs
```rattle
pub const MAX_JSON_BYTES: usize = 1048576;
pub enum InputKind { Number, Checkbox, Text, Select, Hex, Unsupported }
pub struct FormField {
    pub name: String, pub kind: InputKind, pub required: bool,
    pub min: Option<i64>, pub max: Option<i64>,     // numeric bounds or byte-length bounds
    pub options: Vec<String>,                       // enum names
}
pub fn form_fields(def: &EntityDef) -> Vec<FormField>;
/// Text to value. "" is Null for a nullable field. Int/Ref: optional '-', digits, no overflow.
/// Bool: "true"/"on"/"1" and "false"/"off"/"0". Blob: lowercase hex. Real: Err(Unsupported).
pub fn parse_field(field: &FieldDef, text: &str) -> Result<Value, IssueCode>;
pub fn show_field(field: &FieldDef, value: &Value) -> String;        // inverse of parse_field
pub fn row_to_form(row: &Row) -> Vec<(String, String)>;
pub fn row_to_json(row: &Row, out: &mut Vec<u8>);
pub fn valid_from_json(def: &Arc<EntityDef>, json: &[u8]) -> Result<ValidRow, Vec<Issue>>;
```

JSON shape: one flat object, `{"id":7,"title":"..","pinned":true,"due_day":null,...}`, keys in field order after `id`.
Int/Ref are JSON integers, Bool is `true`/`false`, Text/Enum are strings, Blob is a lowercase hex string, Null is
`null`, Real is unsupported (`Unsupported` on decode, `null` on encode). The decoder is a hardening boundary and is
deliberately tiny:

- non-recursive: a nested object or array is `Malformed`, so there is no depth to exhaust;
- input over `MAX_JSON_BYTES`, a number with a fraction or exponent, an integer outside `i64`, an invalid escape, a
  lone surrogate, or trailing bytes is `Malformed`; a repeated key is `Duplicate`;
- an unknown key is `UnknownField`; an `id` key is ignored;
- every index is `.get`, every addition `checked_add`; it is `#[total]`.

### 4.7 Specs and theorems to state (`schema/specs/Lib.antt`, `proofs/`)
Specs import only AnTT's own libraries (`Prim.Native.Nat`, `native.*`, `std.*`), so `antt check` can read them. Model values
and checks with spec-level definitions over `ℕ`, `ℤ`, `Bool` and `List`.

| Id | Statement | Kind |
|---|---|---|
| S1 | `validate cs ≡ Ok v → conforms v.def v.values` | contract on `validate` |
| S2 | `row_check d id vs ≡ Ok r → conforms d r.values`, and `r.values ≡ vs` | contract |
| S3 | `conforms d vs →` every field CHECK body of 4.3 and every entity check holds under `check_sem`, the spec's three-valued SQL semantics | spec lemma (antt) |
| S4 | `check_eval c vs ≡ check_sem c vs` | contract on `check_eval` |
| S5 | `parse_field f (show_field f v) ≡ Ok v` when `field_conforms f v` and `f` is not Real | contract + lemma |
| S6 | decoding `row_to_json r` gives `r.values` (entities with no Real field) | contract |
| S7 | `decode (encode s) ≡ Ok s` | contract |
| S8 | `conforms d vs ∧` field `i` is a non-null Int `→ has_int vs i` (and the other classes) | spec lemma (antt) |
| S9 | `is_safe_text t →` `t` has no `'`; `is_identifier n →` `n` has no `"` | spec lemma (antt) |

S3, S8, S9 and concrete instances on the example schema (by `refl`) go in `proofs/SpecFacts.antt` and must actually be
checked by `scripts/check-specs.sh`. The rest are drafted contracts.

## 5. Crate `db_query` (`query/`)
Modules: `error.rt`, `ast.rt`, `render.rt` (data statements), `ddl.rt` (DDL and meta statements), `migrate.rt` (diff),
`backend.rs` (traits), `store.rs` (generic entity operations), `selfcheck.rs`. The `.rt` modules are `#[total]` and do
no IO. The root re-exports everything.

### 5.1 Shared error type
```rattle
pub enum ConstraintKind { Unique, Check, NotNull, ForeignKey }
pub enum DbError {
    Busy,                                    // lock contention; the only retryable error
    Constraint { kind: ConstraintKind, entity: String, name: String },
    Invalid(Vec<Issue>),                     // validation, or a mapped constraint (5.5)
    NotFound,
    Corrupt(String),                         // stored data does not conform, or bad meta
    Misuse(String),                          // statement does not fit the schema; bad tx state
    Rule(String),                            // a store-level rule failed; its name
    QueueFull,
    Timeout,
    Closed,                                  // pool shut down
    Io(String),
}
pub fn is_retryable(error: &DbError) -> bool;      // true for Busy only
pub fn describe(error: &DbError) -> String;        // one line, for logs and test output
```

`Constraint.name`: for `Check` the constraint name (`cf_..` or `ck_..`), for `Unique` the index name (`uq_..`), for
`NotNull` the field name, for `ForeignKey` `""`.

### 5.2 Statements
```rattle
pub const MAX_PARAMS: usize = 999;
pub const MAX_IN_VALUES: usize = 500;
pub enum Col { Id, Field(usize) }
pub enum Dir { Asc, Desc }
pub enum Filter {
    All,
    Cmp { col: Col, op: CmpOp, value: Value },      // value is never Null
    In { col: Col, values: Vec<Value> },            // 1..=MAX_IN_VALUES values, none Null
    IsNull(Col),
    NotNull(Col),
    And(Vec<Filter>),
    Or(Vec<Filter>),
    Not(Box<Filter>),
}
pub struct Select {
    pub entity: usize,
    pub filter: Filter,
    pub order: Vec<(Col, Dir)>,
    pub limit: Option<u64>,
    pub offset: u64,
}
pub enum Statement {
    // DDL; `entity`, `field`, `unique` index into the schema passed alongside
    CreateTable { entity: usize },
    CreateUnique { entity: usize, unique: usize },
    CreateRefIndex { entity: usize, field: usize },
    AddColumn { entity: usize, field: usize },
    DropTable { name: String },
    DropIndex { name: String },
    // schema bookkeeping
    MetaInit,
    MetaGet,                                  // query: zero rows, or one row [Text(body)]
    MetaPut { body: String },
    // data
    Insert { entity: usize, values: Vec<Value> },             // execute: Outcome.last_id
    Update { entity: usize, id: i64, values: Vec<Value> },    // all fields; Outcome.changed
    Delete { entity: usize, filter: Filter },                 // Outcome.changed
    Select(Select),                           // query: rows [Int(id), field 0, field 1, ...]
    Count { entity: usize, filter: Filter },  // query: one row [Int(n)]
}
pub struct Rendered { pub sql: String, pub params: Vec<Value> }
/// Ok iff the statement fits the schema: indices in range, value counts equal the field count,
/// each filter value has its column's storage class, limits respected, names are identifiers.
pub fn statement_check(schema: &Schema, statement: &Statement) -> Result<(), DbError>;   // Misuse
/// One SQL statement and its parameters. Fails exactly when `statement_check` fails.
pub fn render(schema: &Schema, statement: &Statement) -> Result<Rendered, DbError>;
pub fn is_query(statement: &Statement) -> bool;          // MetaGet, Select, Count
pub fn by_id(entity: usize, id: i64) -> Select;
pub fn by_unique(schema: &Schema, entity: usize, unique: usize, key: &[Value]) -> Result<Select, DbError>;
pub fn by_ref(entity: usize, field: usize, target_id: i64) -> Select;
```

`Statement` is the **backend-facing** surface: SQL backends call `render`, the in-memory backend interprets it.
Applications use `store` (5.5), which builds data statements only from `ValidRow`. A hand-built `Insert` with bad
values is still stopped by the database's constraints.

**Rendering rules** (normative; both backends must give the same results):
- Every identifier is double-quoted and comes from the schema (or passes `is_identifier`, for
  `DropTable`/`DropIndex`). Every `Value` of a data statement becomes the next placeholder `?1, ?2, ...` in
  left-to-right order and is appended to `params`. No value byte reaches `sql`. The only literals are schema integers,
  enum names and `is_safe_text` defaults, in DDL.
- `Select`: `SELECT "id", "f0", ... FROM "e" WHERE <filter> ORDER BY <order>, "id" ASC LIMIT ?n OFFSET ?m`. The `"id"
  ASC` tiebreak is always appended. `limit` and `offset` are bound as `Int`; no limit binds `-1`; a value above
  `i64::MAX` is `Misuse`.
- Filters: `All` → `1`; `Cmp` → `("c" <op> ?k)` with `=`, `<>`, `<`, `<=`, `>`, `>=`; `In` → `("c" IN (?k, ...))`;
  `IsNull` → `("c" IS NULL)`; `NotNull` → `("c" IS NOT NULL)`; `And`/`Or` → parenthesised, empty `And` → `1`, empty
  `Or` → `0`; `Not` → `(NOT ...)`. A comparison with a NULL column is unknown and filters the row out, also under
  `Not` (the rules of 4.3).
- Text compares bytewise (SQLite `BINARY`); `Null` sorts first ascending; `Real` uses `<`.
- `Insert`: `INSERT INTO "e" ("f0", ...) VALUES (?1, ...)`. `Update`: `UPDATE "e" SET "f0" = ?1, ... WHERE "id" = ?n`.
  `Delete`: `DELETE FROM "e" WHERE <filter>`. `Count`: `SELECT COUNT(*) FROM "e" WHERE <filter>`.

**DDL** (golden text for the example's `note_tag`, each statement on one line when rendered, single spaces; `render`
must produce exactly this shape):

```sql
CREATE TABLE "note_tag" ("id" INTEGER PRIMARY KEY AUTOINCREMENT,
 "note" INTEGER NOT NULL REFERENCES "note" ("id") ON DELETE CASCADE,
 "tag" INTEGER NOT NULL REFERENCES "tag" ("id") ON DELETE RESTRICT,
 CONSTRAINT "cf_note_tag_note" CHECK ("note" >= 1),
 CONSTRAINT "cf_note_tag_tag" CHECK ("tag" >= 1)) STRICT
CREATE UNIQUE INDEX "uq_note_tag_pair" ON "note_tag" ("note", "tag")
CREATE INDEX "ix_note_tag_note" ON "note_tag" ("note")
```

- Column: `"name" TYPE [NOT NULL] [DEFAULT lit] [REFERENCES ...]`; then one named `cf_` constraint per field that has
  a CHECK body (4.3), then one named `ck_` constraint per entity check. Entity checks render `Operand::Len(i)` as
  `length(CAST("f" AS BLOB))` and otherwise follow the filter shapes, with integer literals.
- `AUTOINCREMENT`: a committed id is never reused, even after a delete. (Integration note: SQLite rolls the
  counter back with its transaction, so an id handed out by a rolled-back insert *is* reused; both backends do this.)
  `ON DELETE` is `RESTRICT`, `CASCADE` or `SET NULL`.
- `AddColumn`: `ALTER TABLE "e" ADD COLUMN <column>` with an inline unnamed `CHECK`. It is `Misuse` unless the field
  is nullable or has a default, and for a `Ref` field that is not nullable.
- Meta: `CREATE TABLE IF NOT EXISTS "_cascabel_meta" ("id" INTEGER PRIMARY KEY CHECK ("id" = 1), "body" TEXT NOT NULL)
  STRICT`; `SELECT "body" FROM "_cascabel_meta" WHERE "id" = 1`; `INSERT INTO "_cascabel_meta" ("id", "body") VALUES
  (1, ?1) ON CONFLICT ("id") DO UPDATE SET "body" = excluded."body"`.

### 5.3 Migrations
```rattle
pub enum Step {
    CreateTable { entity: usize },            // indices into the NEW schema
    CreateUnique { entity: usize, unique: usize },
    CreateRefIndex { entity: usize, field: usize },
    AddColumn { entity: usize, field: usize },
    DropIndex { name: String },               // destructive
    DropTable { name: String },               // destructive
}
pub enum MigratePolicy { Safe, AllowDestructive }
pub fn diff(old: &Schema, new: &Schema) -> Result<Vec<Step>, DbError>;
pub fn is_destructive(step: &Step) -> bool;
pub fn step_statement(step: &Step) -> Statement;
pub fn step_describe(new: &Schema, step: &Step) -> String;      // the "print migration" line
```

`diff` matches entities and fields by name. A new entity gives `CreateTable`, then its uniques, then a
`CreateRefIndex` per `Ref` field. A new field **appended at the end** of an existing entity gives `AddColumn` (plus
`CreateRefIndex` for a `Ref`). A new or removed unique gives `CreateUnique` or `DropIndex`; a removed entity gives
`DropTable`. Anything else (a changed type, bound, nullability, default or check; a removed, renamed or reordered
field) needs a table rebuild and is `Err(Misuse("rebuild needed: <entity>.<field>"))` in this version. `diff(s, s)` is
empty.

### 5.4 Backend interface (`backend.rs`, Rust dialect)
```rust
pub enum OpenMode { ReadOnly, ReadWrite }
/// Read: a deferred transaction over one snapshot. Write: takes the write lock up front
/// (BEGIN IMMEDIATE), so contention shows as Busy at `begin`, not in the middle.
pub enum TxMode { Read, Write }
pub struct Outcome { pub changed: u64, pub last_id: i64 }       // derive Clone, Copy
pub trait Backend: Send + Sync + 'static {
    type Conn: Connection;
    /// A new, independent connection. The first ReadWrite connection creates the database.
    fn connect(&self, mode: OpenMode) -> Result<Self::Conn, DbError>;
}
/// Used by one thread at a time; may move between threads.
pub trait Connection: Send + 'static {
    /// DDL, MetaInit, MetaPut, Insert, Update, Delete.
    fn execute(&mut self, schema: &Schema, statement: &Statement) -> Result<Outcome, DbError>;
    /// MetaGet, Select, Count. Rows are raw and unchecked.
    fn query(&mut self, schema: &Schema, statement: &Statement) -> Result<Vec<Vec<Value>>, DbError>;
    fn begin(&mut self, mode: TxMode) -> Result<(), DbError>;
    fn commit(&mut self) -> Result<(), DbError>;
    fn rollback(&mut self) -> Result<(), DbError>;
    fn in_transaction(&self) -> bool;
    fn is_broken(&self) -> bool { false }   // can never work again; the pool replaces it between jobs
    /// Called by a pool after each unit of work; clears session state that the work may have left.
    fn reset_session(&mut self) -> Result<(), DbError> { Ok(()) }
}
```

Contract for every backend:
- `execute` with a query statement, `query` with a non-query, or a statement failing `statement_check`, is `Misuse`.
  Outside a transaction each call is its own transaction.
- `begin` inside a transaction, or `commit`/`rollback` outside one, is `Misuse`. A write statement on a `ReadOnly`
  connection or in a `Read` transaction is `Misuse`.
- A failed statement inside a transaction has no effects of its own and leaves the transaction open; the caller
  decides whether to roll back. In these cases the whole transaction is lost instead:
  - PostgreSQL: the server cannot go back to the savepoint before the statement. The statement returns the error of
    that step (`db/postgres/USAGE.md`, section 3).
  - SQLite: an error after which SQLite may have rolled everything back (a full disk, an I/O error, no memory, an
    interrupt, `SQLITE_BUSY`), or any other error with which it did. The statement returns its own error
    (`db/sqlite/README.md`, "Errors inside a transaction").
  - The in-memory backend has no such case.

  Nothing of a lost transaction is stored. Every later statement in it is an error, and so is `commit`.
  `in_transaction` stays true until the caller calls `commit` or `rollback`; after that the connection can be used
  again, unless `is_broken` is true.
- Constraint failures are `Constraint{..}` with the names of 5.1. Lock contention is `Busy`.
- `MetaGet` before `MetaInit` returns zero rows, not an error.
- `reset_session` is called outside a transaction, on a connection that is not broken, and blocks only for a short
  bounded time. After an error the pool drops the connection. The default is only for a backend whose connections keep
  no state between uses; a connection that wraps another one forwards the call. A reset connection is not a new one:
  each backend says what stays (for PostgreSQL, `db/postgres/USAGE.md`, "What the reset leaves").
- Prepare, bind, step and the statement cache are private to an SQL backend. The interface is statement-level so that
  an interpreter (the in-memory backend, a later file-format engine) and an SQL engine are interchangeable, and so
  that no interface anywhere accepts SQL text.

### 5.5 Store operations (`store.rs`, Rust dialect)
Every function is generic over `C: Connection`; `conn: &mut C, schema: &Schema` are written `..`.

```rust
pub fn insert<C: Connection>(.., row: &ValidRow) -> Result<i64, DbError>;
pub fn update<C: Connection>(.., row: &ValidRow) -> Result<(), DbError>;
pub fn delete<C: Connection>(.., entity: usize, id: i64) -> Result<bool, DbError>;
pub fn delete_where<C: Connection>(.., entity: usize, filter: Filter) -> Result<u64, DbError>;
pub fn get<C: Connection>(.., entity: usize, id: i64) -> Result<Option<Row>, DbError>;
pub fn get_by<C: Connection>(.., entity: usize, unique: usize, key: &[Value]) -> Result<Option<Row>, DbError>;
pub fn select<C: Connection>(.., query: &Select) -> Result<Vec<Row>, DbError>;
pub fn referencing<C: Connection>(.., entity: usize, field: usize, target_id: i64) -> Result<Vec<Row>, DbError>;
pub fn count<C: Connection>(.., entity: usize, filter: Filter) -> Result<u64, DbError>;
// These three take only `conn: &mut C` before the listed arguments.
pub fn stored_schema<C: Connection>(conn: &mut C) -> Result<Schema, DbError>;       // empty if none
pub fn plan<C: Connection>(conn: &mut C, target: &Schema) -> Result<Vec<Step>, DbError>;
pub fn migrate<C: Connection>(conn: &mut C, target: &Schema, policy: MigratePolicy) -> Result<Vec<Step>, DbError>;
pub struct StoreRule<C: Connection> {
    pub name: String,
    pub holds: fn(&mut C, &Schema) -> Result<bool, DbError>,
}
pub fn check_rules<C: Connection>(.., rules: &[StoreRule<C>]) -> Result<(), DbError>;
```

- The entity index of a `ValidRow` is `schema.find(&row.def().name)`; not found is `Misuse`.
- `insert` requires `row.id() == None` and `update` requires `Some` (`Misuse` otherwise); `update` of a missing id is
  `NotFound`.
- Every row read back goes through `row_check`; a failure is `Corrupt`. This is what establishes the `Row` invariant
  for data that crossed a backend.
- Constraint mapping, applied by `insert`, `update`, `delete` and `delete_where`: `Unique` →
  `Invalid([Issue{NotUnique, detail: unique name}])`, targeting `Field(i)` for a single-field unique and `Base`
  otherwise; `Check` → `CheckFailed` on `Base` with the constraint name; `NotNull` → `Required` on the field;
  `ForeignKey` → `MissingRef` on writes and `StillReferenced` on deletes, on `Base`. Uniqueness is never checked by
  reading first.
- `migrate` runs `MetaInit`, reads the stored schema (absent → `Schema::empty()`, undecodable → `Corrupt`), computes
  `diff`, refuses destructive steps under `Safe` (`Misuse`, nothing applied), executes each step against `target`,
  then `MetaPut{target.encode()}`. The caller supplies the write transaction. `plan` only reports.
- `check_rules` returns `Rule(name)` for the first rule that is false. A rule is trusted: it gets the
  connection, and must leave `begin`, `commit` and `rollback` to the caller. This is a condition, not checked. The
  promise that `commit_tried == false` means that nothing was written depends on it. `holds` keeps its type, because
  a narrower one would change the public interface.

### 5.6 Specs and theorems (`query/specs/Lib.antt`, `proofs/`)
| Id | Statement | Kind |
|---|---|---|
| Q1 | `render` ok → the placeholders in `sql` are `?1..?n` in order and `n ≡ length params` | contract |
| Q2 | **Non-interference**: two statements of the same shape (equal after erasing each `Value` to its storage class and each `In` list to its length) render the same `sql` | contract + spec lemma |
| Q3 | `params` is the left-to-right list of the statement's values | contract |
| Q4 | rendered identifiers satisfy `is_identifier`, so quoting cannot be escaped (uses S9) | spec lemma (antt) |
| Q5 | `diff s s ≡ Ok []` | contract |
| Q6 | under `Safe`, no step that `migrate` executes is destructive | contract on a pure helper |
| Q7 | the rendered CHECK text denotes `check_sem` | **axiom about SQLite**: tested differentially in `db_sqlite`, never proved |

Q2 is the "injection is unrepresentable" theorem. State `shape` and a spec-level filter renderer in `specs/Lib.antt`,
and check Q2 and Q4 on it in `proofs/SpecFacts.antt` with `antt`.

## 6. Crate `db_sqlite` (`sqlite/`, Rust dialect)
Modules: `mem.rs`, `ffi.rt`, `conn.rs`, `conformance.rs`, `selfcheck.rs`.

### 6.1 In-memory reference backend
```rust
pub struct MemBackend { /* Arc<Mutex<..>> shared by its connections */ }
pub struct MemConn { /* .. */ }
impl MemBackend { pub fn new() -> MemBackend; }
impl Clone for MemBackend;                 // clones share one database
impl Backend for MemBackend { type Conn = MemConn; }
impl Connection for MemConn;
```

It interprets `Statement` directly and never calls `render`.
- State: per table a `BTreeMap<i64, Vec<Value>>`, a next-id counter that never goes back past a committed id (AUTOINCREMENT; it is
  part of the transaction's copy, so a rollback returns it, as SQLite does), the set of
  existing indexes, and the meta body.
- It enforces, in this order: NOT NULL and storage class; field CHECKs and entity checks (through
  `db_schema::field_conforms` and `check_holds`); UNIQUE (only for uniques whose index exists); foreign keys. On
  delete, `Restrict` fails, `Cascade` deletes, `SetNull` nulls. Errors carry the names of 5.1.
- Isolation models WAL: a `Write` transaction works on a private copy of the committed state and publishes it at
  `commit`; a `Read` transaction pins the committed state at `begin`. At most one `Write` transaction exists; a second
  `begin(Write)` returns `Busy` at once. This lets the runtime's retry path be tested without SQLite.
- Filters use the three-valued rules of 4.3 and 5.2; ordering puts `Null` first and ends with id.

### 6.2 SQLite backend
```rust
pub struct SqliteConfig {
    pub path: String,
    pub busy_timeout_ms: u32,        // default 5000
    pub statement_cache: usize,      // default 64
}
pub struct SqliteBackend { /* config */ }
pub struct SqliteConn { /* raw handle, statement cache, in_tx */ }
impl SqliteBackend {
    pub fn file(path: &str) -> SqliteBackend;
    pub fn with_config(config: SqliteConfig) -> SqliteBackend;
}
impl Backend for SqliteBackend { type Conn = SqliteConn; }
impl Connection for SqliteConn;
pub fn sqlite_version() -> String;
```

- `ffi.rt` declares the 26 foreign imports, each with a contract (a `.rs` file cannot hold one). One is SQLite's
  own `sqlite3_libversion_number`. The other 25 are functions of `c/cascabel_sqlite.c`, a trusted C shim over
  `sqlite3_open_v2`, `sqlite3_close_v2`, `sqlite3_busy_timeout`, `sqlite3_extended_result_codes`,
  `sqlite3_extended_errcode`, `sqlite3_errmsg`, `sqlite3_changes64`, `sqlite3_last_insert_rowid`,
  `sqlite3_prepare_v2`, `sqlite3_step`, `sqlite3_reset`, `sqlite3_clear_bindings`, `sqlite3_finalize`,
  `sqlite3_bind_{int64,double,text64,blob64,null}` and `sqlite3_column_{count,type,int64,double,text,blob,bytes}`.
  No SQLite pointer reaches Rattle: a connection or statement is a `u64` handle id that the shim checks against its
  registry of live handles on every call, out-parameters are `&mut u64`, text and blobs go in as slices and come
  back copied into a `&mut [u8]`, and the shim passes `SQLITE_TRANSIENT` itself, so there are no callbacks. No
  C-string literals: build NUL-terminated `Vec<u8>` paths by hand. `axioms.bzl` lists the 26 by name, and
  `docs/sqlite-verification.md` justifies each one.
- Open: `READWRITE|CREATE|NOMUTEX` or `READONLY|NOMUTEX`, extended result codes on, then, through the private
  prepared-statement path with fixed parameterless text, `PRAGMA journal_mode=WAL` (ReadWrite only),
  `synchronous=NORMAL`, `foreign_keys=ON`, `busy_timeout`, and `query_only=ON` for ReadOnly. The shim holds a
  per-connection mutex for every call on a connection or its statements, so `SqliteConn` needs no `unsafe impl Send`.
- `execute`/`query`: `db_query::render`, look the SQL text up in an LRU cache of prepared statements, `reset` and
  `clear_bindings`, bind by `Value` variant, step. `Drop` finalizes the statements and closes.
- Transactions: `BEGIN DEFERRED` / `BEGIN IMMEDIATE`, `COMMIT`, `ROLLBACK`.
- Errors by primary code (`extended & 0xff`): 5 BUSY and 6 LOCKED → `Busy`; 19 CONSTRAINT → by extended code, 2067 and
  1555 `Unique`, 275 `Check`, 1299 `NotNull`, 787 and 1811 (RESTRICT) `ForeignKey`, and 3091 (STRICT storage
  class) `Check` named `cf_<entity>_<field>`; anything else → `Io(message)`. Names come from the
  message: `CHECK constraint failed: <name>` gives the name; `UNIQUE constraint failed: e.f1, e.f2` is matched by
  column list against the entity's uniques to give `uq_..`; `NOT NULL constraint failed: e.f` gives `f`.
- Text that is not UTF-8 on read is `Corrupt`.

### 6.3 Shared conformance suite
```rust
/// Runs the same scenarios against any backend. One line per failure.
pub fn conformance<B: Backend>(backend: &B) -> Vec<String>;
```

`self_check` runs it against `MemBackend` and against `SqliteBackend` on a fresh file under the scratch directory
(from the `CASCABEL_DB_SCRATCH` environment variable, default `$CASCABEL_SCRATCH/db/db_sqlite/run`). It also runs
**differential** cases: the same statement sequence on both, comparing outcomes, rows, and error kinds and names. Each
differential write violates at most one constraint, since engines may report a different one of several.

### 6.4 Staged plan (the chosen SQLite approach)
1. The in-memory backend and the conformance suite, under the rustc proxy.
2. The FFI backend source, compiled today by **rustc** and linked against the system `libsqlite3.so.0` (`-C
link-arg=/usr/lib/x86_64-linux-gnu/libsqlite3.so.0`). This runs real SQLite and checks the renderer, the DDL and Q7
against it. It is not a Rattle build.
3. `scripts/build-ffi.sh`: the Rattle route, written but not runnable yet. Per-crate compile steps, then `rattle
imports`, then `cc imports.o sqlite3.c -o image` with `-DSQLITE_THREADSAFE=2 -DSQLITE_DQS=0 -DSQLITE_OMIT_SHARED_CACHE
-DSQLITE_OMIT_LOAD_EXTENSION -DSQLITE_DEFAULT_FOREIGN_KEYS=1`, then `rattle link --unproved --image image` with
`--foreign-stack 1048576`. `scripts/fetch-sqlite.sh` documents vendoring the amalgamation into `sqlite/vendor/`; it is
not run by default. Mark every unverified step in the script.
4. Not in this spike: a pure-Rattle engine on the SQLite file format (no `mmap`, so no WAL).

Every import in `ffi.rt` is a foreign assumption (an axiom) with a contract. A program that links `db_sqlite` under
Bazel with `axioms = SQLITE_AXIOMS` gets a conditional verdict on exactly those 26: `//db/sqlite/verdict:sqlite_verdict`
and `//db/sqlite/check:check` do. The hand-written scripts still link `--unproved` against the system library and give
no verdict. `db_query` and `db_sqlite` are proved as crates (memory safety only in their Rust-dialect files); the shim
and SQLite are trusted. See `docs/sqlite-verification.md`.

## 7. Crate `db_runtime` (`runtime/`, Rust dialect)
Modules: `queue.rs`, `ticket.rs`, `retry.rs`, `tx.rs`, `pool.rs`, `selfcheck.rs`. Only `std::sync::{Arc, Mutex,
Condvar}`, `std::sync::atomic`, `std::collections::VecDeque`, `std::thread` and `std::time` are used, so the same
source is Rust and Rust-dialect Rattle. No `mpsc` (not exercised in Rattle's dialect tests) and no `async` in this
version.

### 7.1 Building blocks
```rust
/// A bounded multi-producer multi-consumer queue: Mutex<VecDeque<T>> + two Condvars.
pub struct BoundedQueue<T> { /* .. */ }
impl<T> BoundedQueue<T> {
    pub fn new(bound: usize) -> BoundedQueue<T>;
    pub fn push(&self, item: T) -> Result<(), T>;          // blocks while full; Err when closed
    pub fn try_push(&self, item: T) -> Result<(), T>;      // Err when full or closed
    pub fn pop(&self) -> Option<T>;                        // blocks while empty; None once closed and drained
    pub fn close(&self);
    pub fn len(&self) -> usize;
    pub fn is_closed(&self) -> bool;
}
/// The reply half of a submitted job: a one-shot slot (Mutex<Option<..>> + Condvar).
pub struct Ticket<R> { /* .. */ }
impl<R> Ticket<R> {
    pub fn wait(self) -> Result<R, DbError>;
    pub fn wait_timeout(self, millis: u64) -> Result<R, DbError>;   // Timeout; the job still runs
    pub fn try_take(&mut self) -> Option<Result<R, DbError>>;
}
pub struct RetryPolicy { pub max_attempts: u32, pub base_delay_ms: u64, pub max_delay_ms: u64 }   // Clone, Copy
pub fn backoff_ms(policy: &RetryPolicy, attempt: u32) -> u64;   // min(max_delay, base << attempt), saturating
```

### 7.2 Pool
```rust
pub struct PoolConfig {              // Clone
    pub readers: usize,          // default: available_parallelism, at least 1
    pub queue_bound: usize,      // per queue; default 256
    pub stack_bytes: usize,      // worker stack; default 2 MiB (SQLite runs on it)
    pub retry: RetryPolicy,      // default 8 attempts, 2 ms base, 200 ms cap
}
pub fn default_config() -> PoolConfig;
pub struct Db<B: Backend> { /* Arc<Shared<B>> */ }
impl<B: Backend> Clone for Db<B>;
impl<B: Backend> Db<B> {
    /// Opens the writer connection first (it creates the database), then the readers, and starts
    /// one thread per connection. Does not migrate.
    pub fn open(backend: B, schema: Schema, rules: Vec<StoreRule<B::Conn>>, config: PoolConfig) -> Result<Db<B>, DbError>;
    pub fn schema(&self) -> &Schema;
    /// `db_query::store::migrate` to this Db's schema, inside one write transaction.
    pub fn migrate(&self, policy: MigratePolicy) -> Result<Vec<Step>, DbError>;
    /// Runs `work` on a reader inside one Read transaction (one snapshot). Blocks the caller.
    pub fn read<R, F>(&self, work: F) -> Result<R, DbError>
        where R: Send + 'static, F: FnOnce(&mut ReadTx<B::Conn>) -> Result<R, DbError> + Send + 'static;
    /// Runs `work` on the writer inside one Write transaction; commits on Ok once the store
    /// rules pass, rolls back on Err. Reruns `work` on Busy, so it must be re-runnable.
    pub fn transaction<R, F>(&self, work: F) -> Result<R, DbError>
        where R: Send + 'static, F: Fn(&mut WriteTx<B::Conn>) -> Result<R, DbError> + Send + 'static;
    // The four below have the bounds of `read` and `transaction` respectively.
    pub fn submit_read<R, F>(&self, work: F) -> Ticket<R>;
    pub fn submit_transaction<R, F>(&self, work: F) -> Ticket<R>;
    pub fn try_submit_read<R, F>(&self, work: F) -> Result<Ticket<R>, DbError>;         // QueueFull
    pub fn try_submit_transaction<R, F>(&self, work: F) -> Result<Ticket<R>, DbError>;  // QueueFull
    pub fn stats(&self) -> PoolStats;
    /// Closes both queues, lets queued jobs finish, joins the workers. Idempotent.
    pub fn shutdown(&self);
}
pub struct PoolStats {               // Clone, Copy
    pub reads: u64, pub transactions: u64, pub retries: u64,
    pub read_queue: usize, pub write_queue: usize,
}
/// Reads only: get, get_by, select, referencing, count; each delegates to db_query::store.
pub struct ReadTx<'a, C: Connection> { /* &'a mut C, &'a Schema */ }
/// Everything ReadTx has, plus insert, update, delete, delete_where.
pub struct WriteTx<'a, C: Connection> { /* &'a mut C, &'a Schema */ }
```

`ReadTx` and `WriteTx` methods have the names and argument lists of the `store` functions without `conn` and `schema`
(`tx.insert(&valid) -> Result<i64, DbError>`, `tx.select(&query) -> Result<Vec<Row>, DbError>`, ...), plus
`schema(&self) -> &Schema`. Neither exposes the connection, a `Statement`, or `begin`/`commit`.

### 7.3 Behaviour
- **Shape.** One writer connection and `readers` read-only connections, each owned by its own thread (the
  sqlx-sqlite worker shape), which replaces it between jobs if it breaks, started with `thread::Builder::new().stack_size(config.stack_bytes)`.
- **Queues.** One `BoundedQueue<Job>` for the writer (FIFO write serialisation) and one shared by all readers (an
  injector queue; no per-worker queues, no stealing). A job is a `Box<dyn FnOnce(Result<&mut B::Conn, DbError>, &Schema,
  &[StoreRule<B::Conn>]) + Send>` that also fills its ticket. `submit_*` blocks while the queue is full
  (back-pressure); `try_submit_*` fails fast. After `shutdown`, every submit resolves to `Closed`.
- **Write transaction loop**, on the writer thread, for attempts `0..max_attempts`: `begin(Write)` → `work(&mut tx)` →
  `check_rules` → `commit`. On `Busy` from any of them: `rollback` if a transaction is open, sleep `backoff_ms`, try
  again; after the last attempt return `Busy`. On any other error, including `Rule(name)`: `rollback` and return it.
- **Read**, on a reader thread: `begin(Read)` → `work` → `rollback` (a read has nothing to commit). `Busy` at `begin`
  is retried with the same policy; `work` is never rerun.
- **Nesting.** `work` must not call back into the same `Db` and wait: a transaction that waits for another transaction
  deadlocks the single writer. Documented, not prevented.
- **Fairness.** Writes are strictly FIFO. Readers never wait for the writer (WAL), only for a free reader thread.
- **Not done here.** Group commit, a statement-level timeout, checkpoint scheduling.

### 7.4 What the async/epoll version changes
`Ticket<R>` is the future-shaped seam: add a `Waker` slot beside the result and `impl Future for Ticket<R>` (Rattle's
`Future` also needs `finish`), and add `block_on` over `thread::park`. The worker threads stay, because SQLite calls
block; they become the blocking pool under an executor. A reactor (`epoll_wait` plus `eventfd`, both wrapped in
`std::os::linux`) belongs to the web server, not to this crate. `submit_*` would then await queue capacity through an
async semaphore instead of a condition variable. Nothing in sections 4 to 6 changes.

The README says which tokio ideas were used (bounded queues for back-pressure, a shared injector queue, tickets as
join handles, a blocking pool, clean shutdown) and which were not (work stealing, the LIFO slot, a reactor, timers).

## 8. The rustc proxy and the self-checks
No Rattle compiler exists yet, so logic is checked by compiling with rustc after removing Rattle-only syntax. This is
a **proxy**: it catches type and logic errors and says nothing about Rattle's rules or proofs. Say so wherever its
result is reported.

**Rules that keep `.rt` sources strippable** (line-based, as `$CASCABEL_ROOT/proxy_strip.py`):
- each `requires`/`ensures` clause is on **one line** that starts, after indentation, with the keyword, between the
  signature and a `{` on its own line;
- each ghost field is one line starting with `ghost `; a `ghost { .. };` import is one line;
- anything else that only Rattle accepts (an `impl Model for ..` block, `prove! { .. };`) sits between `//
  proxy:skip-begin` and `// proxy:skip-end` lines;
- `#[total]`, `#[never_panics]`, `#[partial]`, `#![total]`, `#![targets(..)]` are alone on a line.

`scripts/proxy_strip.py SRC_DIR OUT_DIR` copies each `.rs` file unchanged and writes each `.rt` file as `.rs` with:
skip regions removed; lines starting with `requires`, `ensures` or `ghost ` removed; the attribute lines above
removed; `Drop` deleted from derive lists (an emptied derive removed); and `#![allow(dead_code, unused)]` put first in
the root.

**Scripts every crate ships** (the integrator runs them in dependency order):

| Script | Does |
|---|---|
| `scripts/proxy-build.sh OUT` | Runs each upstream crate's `proxy-build.sh OUT` (sibling directories), strips this crate into `OUT/<crate>-src/`, and compiles `OUT/lib<crate>.rlib` with `rustc --edition 2024 --crate-type lib --crate-name <crate> -L OUT --extern ..`. |
| `scripts/rustc-check.sh [SCRATCH]` | `SCRATCH` defaults to `$CASCABEL_SCRATCH/db/<crate>`. Runs `proxy-build.sh SCRATCH/proxy`, compiles `check/src/main.rs` against it, runs it, and exits with its status. `db_sqlite` adds the libsqlite3 link argument. |
| `scripts/check-specs.sh` | (schema, query) Copies `specs/Lib.antt` and `proofs/SpecFacts.antt` into a scratch AnTT project and runs `antt check --no-cache`. |
| `scripts/build-unproved.sh` | The `rattle build --unproved` command with `NAME=ROOT,deps` arguments, as `$CASCABEL_ROOT/build.sh`. (Written before a compiler existed; all four ran on 2026-12-18.) |

While an upstream crate is unfinished, a downstream implementer checks against a throwaway stub built from this
document's signatures, kept under their scratch directory and never committed. The committed `rustc-check.sh` always
builds the real sibling crates.

Minimum self-check coverage:
- `db_schema`: well-formedness accept and reject; every row of table 4.3 at and beyond each bound; three-valued
  checks; changeset insert, update and cast; form and JSON round-trips and each hardening rule; schema encode/decode.
- `db_query`: golden SQL for every statement kind on the example; placeholder and parameter counts; Q2 on sampled
  pairs; `statement_check` rejections; `diff` cases; `store` against a small scripted fake `Connection`.
- `db_sqlite`: section 6.3.
- `db_runtime`: queue and ticket behaviour under threads; retry against a fake backend that returns `Busy` a set
  number of times; rollback on error and on rule failure; back-pressure; shutdown; N threads of mixed reads and writes
  with a final count check.

## 9. Guarantees
| Guarantee | How |
|---|---|
| SQL injection is unrepresentable | No interface takes SQL text; values are only parameters (Q1–Q4) |
| No write bypasses validation | `ValidRow` and `Row` have private fields and checking constructors (S1, S2) |
| What validation accepts, the table's CHECKs accept | One field and `Check` semantics drives both (S3, S4); Q7 is an axiom, tested |
| Stored rows that reach the application conform | `row_check` on every read; a failure is `Corrupt` |
| Uniqueness and references are race-free | Delegated to database constraints, then mapped to issues |
| Readers cannot write | `ReadTx` has no write method; reader connections are opened read-only |
| Retried transactions are sound | The closure is `Fn`, sees only the transaction, and runs wholly inside it |
| Destructive migrations are opt-in | `MigratePolicy::Safe` refuses them before anything runs (Q6) |

None of the Rattle-level proofs has been checked. Across FFI nothing is provable.

## 9a. Integration notes (where the implementation differs from the text above)
Each crate's README lists its own additive deviations. The ones a user of several crates meets:
- `db_query` adds `MAX_FILTER_DEPTH = 32`; deeper filters (and deeper entity checks in DDL) are `Misuse`.
- `db_query::store` refuses a `ValidRow` whose `EntityDef` is neither the schema's own nor structurally equal to it.
- The store functions are reached as `db_query::store::*`; only `StoreRule` is re-exported at the crate root.
- `db_schema` adds well-formedness rules: generated `uq_`/`ix_` names are distinct from each other and from entity
  names, check literals are at least `MIN_INT`, and an entity has at most 64 uniques and 64 checks.
- `Db::migrate` also runs the store rules before it commits; dropping the last `Db` clone shuts the pool down.
- With SQLite's busy timeout (default 5 s), contention between two pools on one file is absorbed inside SQLite and
  seldom reaches the runtime as `Busy`; `MemBackend` returns `Busy` at once, which is where the retry path is exercised.
- Every crate ships the same `scripts/proxy_strip.py`, and every `proxy-build.sh` honours
  `CASCABEL_DB_PREBUILT_UPSTREAM=1` so the root check builds each crate once.

## 10. Non-goals for this spike
- Joins, aggregates other than count, group by, subqueries, raw SQL of any kind.
- Natural or composite primary keys: every entity has the surrogate `id`.
- Table rebuilds (changed or dropped columns), renames, down-migrations.
- `Real` in bounds, checks, uniques, defaults, forms and JSON; decimals, dates and timestamps as first-class types
  (use a bounded `Int`).
- Text collations, case-insensitive uniqueness, character-count lengths.
- ~~Postgres or any second SQL backend~~ (decision changed, see below); a pure-Rattle file-format engine.
- An async runtime, reactor, work stealing, group commit, or multi-process coordination beyond SQLite's own busy
  timeout.
- Derive-style generation of typed accessors.
- Checked Rattle proofs, a Rattle build, or a verdict: only `antt` on spec files and the rustc proxy can run today.
- Any integration with a specific application or with the Cascabel web framework's types.

**Decision 2026-12-19 (the owner): add a PostgreSQL backend.** The non-goal "Postgres or any second SQL backend"
above is withdrawn. The backend is the crate pair in `postgres/` (`db_postgres_wire`, plain Rattle: wire codec, SCRAM,
SQL translation, DDL; `db_postgres`, Rust dialect: sockets and the transaction discipline). It speaks the PostgreSQL
v3 protocol natively (no libpq, no C), implements `Backend`/`Connection` unchanged, and must pass the same shared
suites as the SQLite backend (`conformance`, `differential` against `MemBackend`, `stress`); this document's other
sections, `db_query` and `db_runtime` did not change for it. How SQLite's semantics are kept (write lock, snapshot
readers, savepoints, monotonic identity ids via `GENERATED BY DEFAULT AS IDENTITY`, bytewise text, NULL order, constraint names) and what is out of scope (TLS,
the `evolve` rebuild path) are in `postgres/USAGE.md`; what is proved, tested and drafted in
`postgres/PROOF-STATUS.md`.

## 11. Date, instant and exact-decimal fields (GAP-1, GAP-23): design and blocker

Status: **drafted** (design only; no code on this branch). Written on `lane/schema-types` from `99b9b02`.

### 11.1 The need
Apps store civil dates, instants and exact decimals as `Int` columns with the unit in the name and
convert by hand on every read and write; each app picks its own epoch (GAP-23: two proved calendars,
day 0 = 1970-01-01 in one and 0001-01-01 in `cascabel_civil`). Nothing stops seconds going into a
days column, and the stored schema says nothing about the unit.

### 11.2 Options weighed
1. **Three new `FieldType` variants** (chosen):
   - `Date { min: i64, max: i64 }`: `cascabel_civil::Date::day_number` (days from 0001-01-01,
     `0..=MAX_DAY`), so no app picks an epoch; bounds are day numbers inside that range.
   - `Instant { min: i64, max: i64 }`: microseconds since 0001-01-01T00:00:00Z, civil's epoch
     (`Instant` holds nanoseconds in a `u128`; its whole range in microseconds, about 3.2e17,
     fits an `i64`, nanoseconds do not).
   - `Decimal { scale: u8, min: i64, max: i64 }`: the value times 10^scale, an exact integer;
     `scale` at most 18; never through a float.

   All three are `ColumnType::Integer` and `Value::Int` in storage, so `Value`, `Row` storage,
   the backends' binding code and every existing proof about `Value` stay as they are. What is new
   is per variant and additive: `type_text` tokens (`date <min> <max>`, `instant <min> <max>`,
   `decimal <scale> <min> <max>`; existing tokens and therefore every stored schema text are
   unchanged), `field_issues` (bounds inside the type's range, `min <= max`), `field_conforms`
   (the range, like `Int`), the DDL column type and `CHECK (col BETWEEN min AND max)` (the `Int`
   path), the planner (a changed type is a table rebuild, as for `Int`), and the text codecs:
   ISO 8601 `YYYY-MM-DD`, RFC 3339 UTC, and plain decimal text with exactly `scale` places, used
   by `parse_field`/`show_field` and the JSON codec, with the S5 round-trip contract extended to
   them. Typed accessors `Row::date`, `Row::instant`, `Row::decimal` return the raw integer under
   `requires field_has` (db_schema cannot depend on `cascabel_money`, whose `decl` crate depends
   on db_schema; it can depend on `cascabel_civil`, but the integer accessor plus a conversion in
   `civil/shell` keeps db_schema's proof module free of civil's).
2. **A declared refinement over `Int`** (rejected). A refinement must live somewhere every codec
   can see. `FieldType::Int { min, max }`, `FieldDef` and `EntityDef` are built with struct
   literals in about 65 places across the repository, so adding a field to any of them breaks
   more callers than a new variant. A side table on `Schema` (its fields are private, so that
   would compile) does not reach `Row`, the form and JSON codecs or the DDL, which all take an
   `EntityDef`. It would also be absent from the stored schema text, so the migration planner
   could not see a unit change. The unit would be declared apart from the field ("declare once"
   broken), and a raw `Int` write into a date column would still be accepted. It is not the
   sounder change.

### 11.3 Blocker: exhaustive matches outside this lane's scope
Rattle refuses a `match` that does not cover a variant (checked: `error: this match doesn't cover
T::C` from `rattle build --unproved` on a three-variant probe). These matches on `FieldType` have
no wildcard arm, so adding any variant stops them compiling:

| File | Where | Lane rule |
|---|---|---|
| `admin/web/src/describe.rs` | `type_name`, lines 25-34 | forbidden (`admin/web/`) |
| `forms/src/plan.rt` | the widget match, lines 255-286 | forbidden (`forms/`) |
| `lists/src/decl.rt` | `kind_of`, lines 419-428 | outside the scope limit |
| `testkit/src/lib.rt` | lines 258-281 and 353-368 | outside the scope limit |
| `testkit/shell/src/factory.rs` | lines 144-148 | outside the scope limit |

Each needs one arm (forms: refuse as `Unsupported` until a date/decimal widget exists, or map to
a text widget; admin: a name; lists: a kind; testkit: a generator over the integer range). The
lane stopped here, as its brief requires, rather than work around the forbidden files. To
proceed, the coordinator must either let this lane add those arms or sequence it after the lanes
that own `forms/` and `admin/web/`.
