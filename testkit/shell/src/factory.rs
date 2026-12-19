//! Factories derived from the schema: an agent never hand-writes a fixture. Rows come from
//! the proved pure half (`cascabel_testkit::valid_row`, `boundary_row`, `invalid_row`): every
//! valid or boundary row satisfies the entity's bounds and checks and every invalid row does
//! not, as `db_schema::conforms` (proved against db_schema's spec) decides.

use cascabel::client_expr::wire::{Bound, ProcSig};
use cascabel::client_expr::Value as Wire;
use db_schema::{show_field, EntityDef, FieldType, Value};

use crate::client::Args;
use crate::error::{Failure, KitError};
use cascabel_testkit::{boundary_row, invalid_row, valid_row, Breach, Edge, BREACHES, EDGES};

/// The factory of one entity.
#[derive(Clone)]
pub struct Factory {
    def: EntityDef,
}

/// A row the factory made, with the seed that makes it again.
#[derive(Clone)]
pub struct FactoryRow {
    pub seed: u64,
    pub values: Vec<Value>,
}

/// A boundary or invalid variant of a row: which field, how, and the row.
#[derive(Clone)]
pub struct Variant {
    pub field: String,
    pub how: &'static str,
    pub values: Vec<Value>,
}

impl Factory {
    pub fn new(def: EntityDef) -> Factory {
        Factory { def }
    }

    pub fn def(&self) -> &EntityDef {
        &self.def
    }

    /// The row for `seed`: the same seed gives the same row on every run.
    pub fn row(&self, seed: u64) -> Result<FactoryRow, Failure> {
        match valid_row(&self.def, seed) {
            Some(values) => Ok(FactoryRow { seed, values }),
            None => Err(Failure::new(KitError::NoRow, format!("{}: no conforming row from seed {} in {} tries", self.def.name, seed, cascabel_testkit::TRIES))),
        }
    }

    /// `count` rows from seeds `first..first + count`.
    pub fn rows(&self, first: u64, count: u64) -> Result<Vec<FactoryRow>, Failure> {
        (first..first + count).map(|s| self.row(s)).collect()
    }

    fn field(&self, name: &str) -> Result<usize, Failure> {
        match self.def.fields.iter().position(|f| f.name == name) {
            Some(i) => Ok(i),
            None => Err(Failure::new(KitError::NoRow, format!("{} has no field {:?}", self.def.name, name))),
        }
    }

    /// `row` with field `name` set to `value`, kept only if it still conforms.
    pub fn with(&self, row: &FactoryRow, name: &str, value: Value) -> Result<FactoryRow, Failure> {
        let at = self.field(name)?;
        let mut values = row.values.clone();
        values[at] = value;
        if db_schema::conforms(&self.def, &values) {
            Ok(FactoryRow { seed: row.seed, values })
        } else {
            Err(Failure::new(KitError::NoRow, format!("{}: setting {} breaks the schema", self.def.name, name)))
        }
    }

    /// Every boundary variant of `base`: each field at its low and high edge, and Null where
    /// nullable, kept only when the whole row still conforms (a check across fields can
    /// refuse an edge).
    pub fn boundaries(&self, base: &FactoryRow) -> Vec<Variant> {
        let mut out = Vec::new();
        for (at, f) in self.def.fields.iter().enumerate() {
            for edge in EDGES.iter() {
                if let Some(values) = boundary_row(&self.def, &base.values, at, *edge) {
                    out.push(Variant { field: f.name.clone(), how: edge.code(), values });
                }
            }
        }
        out
    }

    /// Every invalid variant of `base`: each field broken in each way its type allows. Each
    /// row is one the schema refuses.
    pub fn invalids(&self, base: &FactoryRow) -> Vec<Variant> {
        let mut out = Vec::new();
        for (at, f) in self.def.fields.iter().enumerate() {
            for breach in BREACHES.iter() {
                if let Some(values) = invalid_row(&self.def, &base.values, at, *breach) {
                    out.push(Variant { field: f.name.clone(), how: breach.code(), values });
                }
            }
        }
        out
    }

    /// Arguments for `sig` from a row: every argument whose name is a field of the entity,
    /// in the wire type the procedure declares (a form procedure takes numbers as text, as
    /// the form shows them, `show_field`). Arguments that are not fields (an `id`) are left
    /// for the caller to set.
    pub fn args(&self, values: &[Value], sig: &ProcSig) -> Args {
        let mut args = Args::for_proc(sig);
        for shape in sig.args().fields().iter() {
            let name = String::from_utf8_lossy(shape.name.as_bytes()).to_string();
            let at = match self.def.fields.iter().position(|f| f.name == name) {
                Some(i) => i,
                None => continue,
            };
            let (field, value) = (&self.def.fields[at], &values[at]);
            let wire = match shape.bound {
                Bound::Str { .. } => Wire::Str(show_field(field, value).into_bytes()),
                Bound::Bool => Wire::Bool(matches!(value, Value::Int(1))),
                Bound::Int { .. } => match value {
                    Value::Int(v) => Wire::Int(*v),
                    _ => Wire::Int(0),
                },
                _ => continue,
            };
            args = args.set(&name, wire);
        }
        args
    }

    /// The text a row's field shows as (`show_field`), for assertions on rendered pages.
    pub fn shown(&self, values: &[Value], name: &str) -> Result<String, Failure> {
        let at = self.field(name)?;
        Ok(show_field(&self.def.fields[at], &values[at]))
    }

    /// The fields whose generated values are in bounds by the generator's own proved contract
    /// (not only by the `conforms` filter).
    pub fn by_construction(&self) -> Vec<String> {
        self.def
            .fields
            .iter()
            .filter(|f| match &f.ty {
                FieldType::Int { min, max } => min <= max,
                FieldType::Text { min_len, max_len } => min_len <= max_len,
                FieldType::Bool | FieldType::Blob { .. } | FieldType::Ref { .. } => true,
                FieldType::Real | FieldType::Enum { .. } => false,
            })
            .map(|f| f.name.clone())
            .collect()
    }
}

/// The edge and breach names, for reports.
pub fn edge_codes() -> Vec<&'static str> {
    EDGES.iter().map(|e: &Edge| e.code()).collect()
}

pub fn breach_codes() -> Vec<&'static str> {
    BREACHES.iter().map(|b: &Breach| b.code()).collect()
}
