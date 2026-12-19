// cascabel_money_decl: what an app declares about money, and the seams to persistence and
// forms. Rust dialect; tested, not proved. The arithmetic is cascabel_money (plain Rattle,
// proved); this crate only records choices, renders them for review, and moves amounts
// between `Money<C>` and a db_schema column or a form's text.
//
// An app writes one `MoneyDecl`: its money fields, its tax rules and the conversions it
// allows. Every default is the safe one (non-negative, integer minor units, half-even
// rounding) and every change from a default shows in `describe()`.
//
// A field's currency is either a type (`MoneyField::of::<USD>`, values are `Money<USD>`) or
// data (`AnyMoneyField`, values are `AnyMoney`): a sibling column holds the currency code, and
// the field declares the closed `CurrencySet` that column may hold. `Totals` sums amounts of
// mixed currencies, one sum per currency.

use cascabel_json::{encode, Json, Member, Number};
use cascabel_money::{
    currency, currency_at, AnyMoney, Currency, CurrencyInfo, Decimal, Error, Money, Percent, Rounding, CURRENCY_COUNT, MAX_COEFFICIENT,
};
use db_schema::{is_identifier, FieldDef, FieldType, Value};

/// Whether a field may hold a negative amount.
#[derive(Clone, Copy)]
pub enum Sign {
    /// The default: a negative amount is refused with `money.negative`.
    NonNegative,
    /// Refunds, adjustments, balances.
    AnySign,
}

/// How a field is stored.
#[derive(Clone, Copy)]
pub enum Storage {
    /// The default: an INTEGER (i64) column of minor units. Exact, sortable, summable in SQL.
    MinorUnits,
    /// A TEXT column holding the canonical decimal text ("12.50").
    Text,
}

/// One money field of an entity.
#[derive(Clone, Copy)]
pub struct MoneyField {
    name: &'static str,
    currency: CurrencyInfo,
    sign: Sign,
    storage: Storage,
    rounding: Rounding,
}

/// A field-level refusal: which field, and the stable code of why.
#[derive(Clone, Copy)]
pub struct FieldError {
    pub field: &'static str,
    pub error: Error,
}

impl FieldError {
    pub fn code(&self) -> &'static str {
        self.error.code()
    }
}

impl MoneyField {
    /// A field `name` (`entity.field`, e.g. "invoice.total") of currency `C`: non-negative,
    /// stored as integer minor units, rounded half-even when a computation must round.
    pub fn of<C: Currency>(name: &'static str) -> MoneyField {
        MoneyField { name, currency: C::info(), sign: Sign::NonNegative, storage: Storage::MinorUnits, rounding: Rounding::HalfEven }
    }

    /// Allows negative amounts (shown in the review table).
    pub fn allow_negative(self) -> MoneyField {
        MoneyField { sign: Sign::AnySign, ..self }
    }

    /// Stores the canonical decimal text instead of minor units (shown in the review table).
    pub fn stored_as_text(self) -> MoneyField {
        MoneyField { storage: Storage::Text, ..self }
    }

    /// The rounding used when a computed amount is stored in this field.
    pub fn rounding(self, mode: Rounding) -> MoneyField {
        MoneyField { rounding: mode, ..self }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn currency(&self) -> CurrencyInfo {
        self.currency
    }

    pub fn rounding_mode(&self) -> Rounding {
        self.rounding
    }

    /// `m` if it may be stored here: the same currency, and the sign the field allows.
    pub fn accept<C: Currency>(&self, m: Money<C>) -> Result<Money<C>, FieldError> {
        if !C::info().same(self.currency) {
            return Err(FieldError { field: self.name, error: Error::CurrencyMismatch });
        }
        if m.is_negative() {
            if let Sign::NonNegative = self.sign {
                return Err(FieldError { field: self.name, error: Error::Negative });
            }
        }
        Ok(m)
    }

    /// The form seam: a submitted text ("12.50") read exactly and checked. Digits below the
    /// minor unit are refused (`money.inexact`), never rounded silently.
    pub fn parse_input<C: Currency>(&self, text: &str) -> Result<Money<C>, FieldError> {
        match Money::<C>::parse(text.trim().as_bytes()) {
            Ok(m) => self.accept(m),
            Err(error) => Err(FieldError { field: self.name, error }),
        }
    }

    /// The text a form shows for `m` ("12.50").
    pub fn show<C: Currency>(&self, m: Money<C>) -> String {
        String::from_utf8(m.format()).unwrap_or_default()
    }

    /// The column name: the part after the last `.` of the field's name.
    pub fn column_name(&self) -> &'static str {
        last_segment(self.name)
    }

    /// The db seam: the db_schema column this field needs. Minor units are an Int column
    /// bounded to ±(10^18 − 1) (0 below for a non-negative field); text is a Text column of
    /// at most 21 bytes ("-", 18 digits, "." and a margin).
    pub fn column(&self) -> FieldDef {
        let max = MAX_COEFFICIENT as i64;
        let ty = match self.storage {
            Storage::MinorUnits => FieldType::Int { min: if let Sign::NonNegative = self.sign { 0 } else { -max }, max },
            Storage::Text => FieldType::Text { min_len: 1, max_len: 21 },
        };
        FieldDef { name: self.column_name().to_string(), ty, nullable: false, default: None }
    }

    /// `m` as the stored value.
    pub fn to_value<C: Currency>(&self, m: Money<C>) -> Result<Value, FieldError> {
        let m = self.accept(m)?;
        Ok(match self.storage {
            Storage::MinorUnits => Value::Int(m.minor_units()),
            Storage::Text => Value::Text(self.show(m)),
        })
    }

    /// A stored value read back, with the same checks as on the way in.
    pub fn from_value<C: Currency>(&self, v: &Value) -> Result<Money<C>, FieldError> {
        let parsed = match (self.storage, v) {
            (Storage::MinorUnits, Value::Int(n)) => Money::<C>::from_minor(*n),
            (Storage::Text, Value::Text(t)) => Money::<C>::parse(t.as_bytes()),
            _ => Err(Error::Syntax),
        };
        match parsed {
            Ok(m) => self.accept(m),
            Err(error) => Err(FieldError { field: self.name, error }),
        }
    }
}

/// A tax applied per line: `TaxLine::compute(net, rate, rounding)`.
#[derive(Clone, Copy)]
pub struct TaxRule {
    name: &'static str,
    rate: Percent,
    rounding: Rounding,
}

impl TaxRule {
    pub fn rate(&self) -> Percent {
        self.rate
    }
    pub fn rounding(&self) -> Rounding {
        self.rounding
    }
}

/// A currency pair the app converts between; the rate itself is a run-time `Rate<From, To>`.
#[derive(Clone, Copy)]
pub struct Conversion {
    from: CurrencyInfo,
    to: CurrencyInfo,
    rounding: Rounding,
}

/// A problem with a declaration, found by `MoneyDecl::check`.
#[derive(Clone, Copy)]
pub enum DeclIssue {
    /// A field name that is not `entity.field` with db identifiers on both sides.
    BadName(&'static str),
    /// The same field declared twice.
    DuplicateField(&'static str),
    /// The same tax name declared twice.
    DuplicateTax(&'static str),
    /// A field whose currency is data but whose currency set is empty.
    EmptyCurrencySet(&'static str),
    /// A field whose currency column name is not a db identifier, or is the column of a money
    /// field of the same entity.
    BadCurrencyColumn(&'static str),
    /// Two fields of one entity share a currency column but declare different currency sets.
    CurrencySetsDiffer(&'static str),
}

impl DeclIssue {
    pub fn code(&self) -> &'static str {
        match self {
            DeclIssue::BadName(_) => "money.decl.bad_name",
            DeclIssue::DuplicateField(_) => "money.decl.duplicate_field",
            DeclIssue::DuplicateTax(_) => "money.decl.duplicate_tax",
            DeclIssue::EmptyCurrencySet(_) => "money.decl.empty_currency_set",
            DeclIssue::BadCurrencyColumn(_) => "money.decl.bad_currency_column",
            DeclIssue::CurrencySetsDiffer(_) => "money.decl.currency_sets_differ",
        }
    }
    pub fn subject(&self) -> &'static str {
        match self {
            DeclIssue::BadName(n)
            | DeclIssue::DuplicateField(n)
            | DeclIssue::DuplicateTax(n)
            | DeclIssue::EmptyCurrencySet(n)
            | DeclIssue::BadCurrencyColumn(n)
            | DeclIssue::CurrencySetsDiffer(n) => n,
        }
    }
}

/// Everything an app declares about money.
pub struct MoneyDecl {
    fields: Vec<MoneyField>,
    any_fields: Vec<AnyMoneyField>,
    taxes: Vec<TaxRule>,
    conversions: Vec<Conversion>,
}

/// The part before the first `.` of a field's name (the whole name if there is none).
fn entity_of(name: &str) -> &str {
    match name.split_once('.') {
        Some((entity, _)) => entity,
        None => name,
    }
}

fn entity_field_name(name: &str) -> bool {
    match name.split_once('.') {
        Some((entity, column)) => is_identifier(entity) && is_identifier(column),
        None => false,
    }
}

fn currency_text(c: CurrencyInfo) -> String {
    String::from_utf8(c.code().to_vec()).unwrap_or_default()
}

fn sign_text(s: Sign) -> &'static str {
    match s {
        Sign::NonNegative => "non_negative",
        Sign::AnySign => "any",
    }
}

fn storage_text(s: Storage) -> &'static str {
    match s {
        Storage::MinorUnits => "minor_units",
        Storage::Text => "text",
    }
}

fn decimal_text(p: Percent) -> String {
    String::from_utf8(p.value().format()).unwrap_or_default()
}

fn s(text: &str) -> Json {
    Json::Str(text.as_bytes().to_vec())
}

fn member(key: &str, value: Json) -> Member {
    Member { key: key.as_bytes().to_vec(), value }
}

impl MoneyDecl {
    pub fn new() -> MoneyDecl {
        MoneyDecl { fields: Vec::new(), any_fields: Vec::new(), taxes: Vec::new(), conversions: Vec::new() }
    }

    pub fn field(mut self, f: MoneyField) -> MoneyDecl {
        self.fields.push(f);
        self
    }

    /// A field whose currency is data (see `AnyMoneyField`).
    pub fn any_field(mut self, f: AnyMoneyField) -> MoneyDecl {
        self.any_fields.push(f);
        self
    }

    pub fn any_fields(&self) -> &[AnyMoneyField] {
        &self.any_fields
    }

    pub fn find_any(&self, name: &str) -> Option<AnyMoneyField> {
        self.any_fields.iter().copied().find(|f| f.name == name)
    }

    pub fn tax(mut self, name: &'static str, rate: Percent, rounding: Rounding) -> MoneyDecl {
        self.taxes.push(TaxRule { name, rate, rounding });
        self
    }

    pub fn conversion<From: Currency, To: Currency>(mut self, rounding: Rounding) -> MoneyDecl {
        self.conversions.push(Conversion { from: From::info(), to: To::info(), rounding });
        self
    }

    pub fn fields(&self) -> &[MoneyField] {
        &self.fields
    }

    pub fn find(&self, name: &str) -> Option<MoneyField> {
        self.fields.iter().copied().find(|f| f.name == name)
    }

    pub fn find_tax(&self, name: &str) -> Option<TaxRule> {
        self.taxes.iter().copied().find(|t| t.name == name)
    }

    /// Every problem with the declaration; empty means it is usable. Call at start-up.
    pub fn check(&self) -> Vec<DeclIssue> {
        let mut issues = Vec::new();
        for (i, f) in self.fields.iter().enumerate() {
            if !entity_field_name(f.name) {
                issues.push(DeclIssue::BadName(f.name));
            }
            if self.fields[..i].iter().any(|g| g.name == f.name) {
                issues.push(DeclIssue::DuplicateField(f.name));
            }
        }
        for (i, f) in self.any_fields.iter().enumerate() {
            if !entity_field_name(f.name) {
                issues.push(DeclIssue::BadName(f.name));
            }
            if self.fields.iter().any(|g| g.name == f.name) || self.any_fields[..i].iter().any(|g| g.name == f.name) {
                issues.push(DeclIssue::DuplicateField(f.name));
            }
            if f.currencies.is_empty() {
                issues.push(DeclIssue::EmptyCurrencySet(f.name));
            }
            let entity = entity_of(f.name);
            let clashes = self.fields.iter().any(|g| entity_of(g.name) == entity && g.column_name() == f.currency_column)
                || self.any_fields.iter().any(|g| entity_of(g.name) == entity && g.column_name() == f.currency_column);
            if !is_identifier(f.currency_column) || clashes {
                issues.push(DeclIssue::BadCurrencyColumn(f.name));
            }
            if self.any_fields[..i].iter().any(|g| {
                entity_of(g.name) == entity && g.currency_column == f.currency_column && g.currencies.mask != f.currencies.mask
            }) {
                issues.push(DeclIssue::CurrencySetsDiffer(f.name));
            }
        }
        for (i, t) in self.taxes.iter().enumerate() {
            if self.taxes[..i].iter().any(|u| u.name == t.name) {
                issues.push(DeclIssue::DuplicateTax(t.name));
            }
        }
        issues
    }

    /// The declaration as Markdown tables, for review.
    pub fn describe(&self) -> String {
        let mut out = String::new();
        out.push_str("## Money\n\n| field | currency | minor unit | sign | stored as | rounding |\n|---|---|---|---|---|---|\n");
        for f in &self.fields {
            let stored = match f.storage {
                Storage::MinorUnits => "integer minor units",
                Storage::Text => "decimal text",
            };
            out.push_str(&format!(
                "| {} | {} ({}) | 10^-{} | {} | {} | {} |\n",
                f.name, currency_text(f.currency), f.currency.number(), f.currency.exponent(),
                if let Sign::NonNegative = f.sign { "non-negative" } else { "any sign" }, stored, f.rounding.name()
            ));
        }
        for f in &self.any_fields {
            let stored = match f.storage {
                Storage::MinorUnits => "integer minor units",
                Storage::Text => "decimal text",
            };
            out.push_str(&format!(
                "| {} | one of {} (column {}) | {} | {} | {} | {} |\n",
                f.name, f.currencies.codes_text(), f.currency_column, f.currencies.exponents_text(),
                if let Sign::NonNegative = f.sign { "non-negative" } else { "any sign" }, stored, f.rounding.name()
            ));
        }
        if !self.taxes.is_empty() {
            out.push_str("\n| tax | rate | rounding | rounding point |\n|---|---|---|---|\n");
            for t in &self.taxes {
                out.push_str(&format!(
                    "| {} | {}% | {} | each line: tax rounded once to the minor unit; gross = net + tax exactly |\n",
                    t.name, decimal_text(t.rate), t.rounding.name()
                ));
            }
        }
        if !self.conversions.is_empty() {
            out.push_str("\n| conversion | rounding | rate |\n|---|---|---|\n");
            for c in &self.conversions {
                out.push_str(&format!(
                    "| {} -> {} | {} | a `Rate<{}, {}>` value given at run time |\n",
                    currency_text(c.from), currency_text(c.to), c.rounding.name(), currency_text(c.from), currency_text(c.to)
                ));
            }
        }
        out
    }

    /// The declaration as JSON, for tooling.
    pub fn describe_json(&self) -> Vec<u8> {
        let fields = self
            .fields
            .iter()
            .map(|f| {
                Json::Object(vec![
                    member("name", s(f.name)),
                    member("currency", s(&currency_text(f.currency))),
                    member("number", Json::Number(Number::from_u64(f.currency.number() as u64))),
                    member("exponent", Json::Number(Number::from_u64(f.currency.exponent() as u64))),
                    member("sign", s(sign_text(f.sign))),
                    member("storage", s(storage_text(f.storage))),
                    member("rounding", s(f.rounding.name())),
                ])
            })
            .collect();
        let any_fields = self
            .any_fields
            .iter()
            .map(|f| {
                let currencies = f.currencies.members().iter().map(|c| s(&currency_text(*c))).collect();
                Json::Object(vec![
                    member("name", s(f.name)),
                    member("currency_column", s(f.currency_column)),
                    member("currencies", Json::Array(currencies)),
                    member("sign", s(sign_text(f.sign))),
                    member("storage", s(storage_text(f.storage))),
                    member("rounding", s(f.rounding.name())),
                ])
            })
            .collect();
        let taxes = self
            .taxes
            .iter()
            .map(|t| {
                Json::Object(vec![
                    member("name", s(t.name)),
                    member("percent", s(&decimal_text(t.rate))),
                    member("rounding", s(t.rounding.name())),
                    member("rounding_point", s("line")),
                ])
            })
            .collect();
        let conversions = self
            .conversions
            .iter()
            .map(|c| {
                Json::Object(vec![
                    member("from", s(&currency_text(c.from))),
                    member("to", s(&currency_text(c.to))),
                    member("rounding", s(c.rounding.name())),
                ])
            })
            .collect();
        let doc = Json::Object(vec![member(
            "money",
            Json::Object(vec![
                member("fields", Json::Array(fields)),
                member("any_currency_fields", Json::Array(any_fields)),
                member("taxes", Json::Array(taxes)),
                member("conversions", Json::Array(conversions)),
            ]),
        )]);
        encode(&doc)
    }
}

/// `d` as a JSON number with the same text as `Decimal::format` (`12.50`, `0.10`, `-3`), so
/// a response keeps the scale exactly: `cascabel::Json::number(json_number(d)?)`, or put it
/// in a `cascabel_json::Json::Number`. Never goes through a float. Expected to be `Some` for
/// every `Decimal`: the canonical text has been RFC 8259 number text on every input tested
/// (every scale and sign in money_check), but that is not proved, and `None` would mean the
/// two grammars disagree.
pub fn json_number(d: Decimal) -> Option<Number> {
    Number::parse(d.format().as_slice())
}

/// `amount` as a JSON number in its currency's minor-unit scale (`12.50` for USD, `5` for
/// JPY), as `json_number` does for its decimal.
pub fn money_json_number<C: Currency>(amount: Money<C>) -> Option<Number> {
    json_number(amount.to_decimal())
}

// ---------------------------------------------------------------------------
// Currencies as data: a declared set, a field whose currency is a sibling column, totals
// ---------------------------------------------------------------------------

/// The closed set of currencies a field accepts as data, declared once. A bit per entry of
/// cascabel_money's ISO 4217 table, so it is `Copy` and holds only table currencies; the
/// order of `members()` is the table's.
#[derive(Clone, Copy)]
pub struct CurrencySet {
    mask: u64,
}

/// The table index of `c`. Every `CurrencyInfo` comes from the table, so it is found.
fn table_index(c: CurrencyInfo) -> Option<usize> {
    let mut i = 0;
    while i < CURRENCY_COUNT {
        if let Some(t) = currency_at(i) {
            if t.same(c) {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

impl CurrencySet {
    /// The empty set (refused by `MoneyDecl::check` on a field).
    pub fn new() -> CurrencySet {
        CurrencySet { mask: 0 }
    }

    /// The set with `C` added.
    pub fn with<C: Currency>(self) -> CurrencySet {
        self.with_info(C::info())
    }

    /// The set with `c` added: for table currencies that have no marker type.
    pub fn with_info(self, c: CurrencyInfo) -> CurrencySet {
        match table_index(c) {
            Some(i) => CurrencySet { mask: self.mask | (1u64 << i) },
            None => self,
        }
    }

    pub fn contains(&self, c: CurrencyInfo) -> bool {
        match table_index(c) {
            Some(i) => self.mask & (1u64 << i) != 0,
            None => false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.mask == 0
    }

    /// The members, in table order.
    pub fn members(&self) -> Vec<CurrencyInfo> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < CURRENCY_COUNT {
            if self.mask & (1u64 << i) != 0 {
                if let Some(c) = currency_at(i) {
                    out.push(c);
                }
            }
            i += 1;
        }
        out
    }

    /// The checked run-time currency for a code read from a row, a form or JSON:
    /// `money.unknown_currency` if it is not an ISO 4217 code in the table,
    /// `money.currency_not_declared` if it is but is not in this set.
    pub fn parse(&self, code: &[u8]) -> Result<CurrencyInfo, Error> {
        let c = currency(code)?;
        if self.contains(c) {
            Ok(c)
        } else {
            Err(Error::CurrencyNotDeclared)
        }
    }

    /// `c` if it is in the set, else `money.currency_not_declared`.
    pub fn check(&self, c: CurrencyInfo) -> Result<CurrencyInfo, Error> {
        if self.contains(c) {
            Ok(c)
        } else {
            Err(Error::CurrencyNotDeclared)
        }
    }

    fn codes_text(&self) -> String {
        let codes: Vec<String> = self.members().iter().map(|c| currency_text(*c)).collect();
        codes.join(", ")
    }

    fn exponents_text(&self) -> String {
        let parts: Vec<String> = self.members().iter().map(|c| format!("{} 10^-{}", currency_text(*c), c.exponent())).collect();
        parts.join(", ")
    }
}

/// A money field whose currency is data: the amount column `name` (`entity.field`) and a
/// sibling column `currency_column` of the same entity holding the ISO 4217 code, which must
/// be one of `currencies`. Several amount fields of one entity may share a currency column
/// (an invoice's total and tax are in the invoice's currency). The same defaults as
/// `MoneyField`: non-negative, integer minor units, half-even rounding.
#[derive(Clone, Copy)]
pub struct AnyMoneyField {
    name: &'static str,
    currency_column: &'static str,
    currencies: CurrencySet,
    sign: Sign,
    storage: Storage,
    rounding: Rounding,
}

fn last_segment(name: &'static str) -> &'static str {
    match name.rfind('.') {
        Some(i) => &name[i + 1..],
        None => name,
    }
}

impl AnyMoneyField {
    /// The field `name` (e.g. "project.hourly_rate"), its currency in the column
    /// `currency_column` of the same entity (e.g. "currency"), one of `currencies`.
    pub fn of(name: &'static str, currency_column: &'static str, currencies: CurrencySet) -> AnyMoneyField {
        AnyMoneyField {
            name,
            currency_column,
            currencies,
            sign: Sign::NonNegative,
            storage: Storage::MinorUnits,
            rounding: Rounding::HalfEven,
        }
    }

    pub fn allow_negative(self) -> AnyMoneyField {
        AnyMoneyField { sign: Sign::AnySign, ..self }
    }

    pub fn stored_as_text(self) -> AnyMoneyField {
        AnyMoneyField { storage: Storage::Text, ..self }
    }

    pub fn rounding(self, mode: Rounding) -> AnyMoneyField {
        AnyMoneyField { rounding: mode, ..self }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn currencies(&self) -> CurrencySet {
        self.currencies
    }

    pub fn rounding_mode(&self) -> Rounding {
        self.rounding
    }

    /// The amount column's name: the part after the last `.` of the field's name.
    pub fn column_name(&self) -> &'static str {
        last_segment(self.name)
    }

    pub fn currency_column_name(&self) -> &'static str {
        self.currency_column
    }

    fn refuse<T>(&self, error: Error) -> Result<T, FieldError> {
        Err(FieldError { field: self.name, error })
    }

    /// `m` if it may be stored here: a declared currency, and the sign the field allows.
    pub fn accept(&self, m: AnyMoney) -> Result<AnyMoney, FieldError> {
        if !self.currencies.contains(m.currency()) {
            return self.refuse(Error::CurrencyNotDeclared);
        }
        if m.is_negative() {
            if let Sign::NonNegative = self.sign {
                return self.refuse(Error::Negative);
            }
        }
        Ok(m)
    }

    /// A currency code read for this field (a form's select, a row, JSON), checked against
    /// the declared set.
    pub fn parse_currency(&self, code: &str) -> Result<CurrencyInfo, FieldError> {
        match self.currencies.parse(code.trim().as_bytes()) {
            Ok(c) => Ok(c),
            Err(error) => self.refuse(error),
        }
    }

    /// The form seam: the submitted currency code and amount text, read exactly and checked.
    /// The amount is read at the chosen currency's minor unit; digits below it are refused
    /// (`money.inexact`), never rounded silently.
    pub fn parse_input(&self, currency_code: &str, amount: &str) -> Result<AnyMoney, FieldError> {
        let c = self.parse_currency(currency_code)?;
        match AnyMoney::parse(c, amount.trim().as_bytes()) {
            Ok(m) => self.accept(m),
            Err(error) => self.refuse(error),
        }
    }

    /// The text a form shows for `m`, at its currency's exponent ("12.50", "1200").
    pub fn show(&self, m: AnyMoney) -> String {
        String::from_utf8(m.format()).unwrap_or_default()
    }

    /// The currency's code as text ("EUR").
    pub fn show_currency(&self, m: AnyMoney) -> String {
        currency_text(m.currency())
    }

    /// The db seam for the amount: as `MoneyField::column`.
    pub fn column(&self) -> FieldDef {
        let max = MAX_COEFFICIENT as i64;
        let ty = match self.storage {
            Storage::MinorUnits => FieldType::Int { min: if let Sign::NonNegative = self.sign { 0 } else { -max }, max },
            Storage::Text => FieldType::Text { min_len: 1, max_len: 21 },
        };
        FieldDef { name: self.column_name().to_string(), ty, nullable: false, default: None }
    }

    /// The db seam for the currency: a Text column of exactly three bytes. Membership in the
    /// declared set is checked on every read and write (`from_values`, `to_values`).
    pub fn currency_column(&self) -> FieldDef {
        FieldDef {
            name: self.currency_column.to_string(),
            ty: FieldType::Text { min_len: 3, max_len: 3 },
            nullable: false,
            default: None,
        }
    }

    /// `m` as the stored values: (currency column, amount column).
    pub fn to_values(&self, m: AnyMoney) -> Result<(Value, Value), FieldError> {
        let m = self.accept(m)?;
        let amount = match self.storage {
            Storage::MinorUnits => Value::Int(m.minor_units()),
            Storage::Text => Value::Text(self.show(m)),
        };
        Ok((Value::Text(currency_text(m.currency())), amount))
    }

    /// Stored values read back, with the same checks as on the way in: the code must be a
    /// declared currency, and the amount is read at that currency's minor unit.
    pub fn from_values(&self, currency_value: &Value, amount: &Value) -> Result<AnyMoney, FieldError> {
        // A stored code is read as is (no trimming, unlike a form's text).
        let c = match currency_value {
            Value::Text(t) => match self.currencies.parse(t.as_bytes()) {
                Ok(c) => c,
                Err(error) => return self.refuse(error),
            },
            _ => return self.refuse(Error::UnknownCurrency),
        };
        let parsed = match (self.storage, amount) {
            (Storage::MinorUnits, Value::Int(n)) => AnyMoney::from_minor(c, *n),
            (Storage::Text, Value::Text(t)) => AnyMoney::parse(c, t.as_bytes()),
            _ => Err(Error::Syntax),
        };
        match parsed {
            Ok(m) => self.accept(m),
            Err(error) => self.refuse(error),
        }
    }

    /// The JSON seam: `{"currency":"EUR","amount":"12.50"}`. The amount is a string of the
    /// canonical decimal text, never a JSON number (which a reader may hold as a float).
    pub fn to_json(&self, m: AnyMoney) -> Result<Json, FieldError> {
        let m = self.accept(m)?;
        Ok(Json::Object(vec![member("currency", s(&currency_text(m.currency()))), member("amount", s(&self.show(m)))]))
    }

    /// `to_json`'s shape read back: an object with exactly the members `currency` and `amount`,
    /// both strings; the same checks as `parse_input`.
    pub fn from_json(&self, j: &Json) -> Result<AnyMoney, FieldError> {
        let members = match j {
            Json::Object(ms) => ms,
            _ => return self.refuse(Error::Syntax),
        };
        let mut code: Option<&[u8]> = None;
        let mut amount: Option<&[u8]> = None;
        for m in members {
            let slot = if m.key == b"currency" {
                &mut code
            } else if m.key == b"amount" {
                &mut amount
            } else {
                return self.refuse(Error::Syntax);
            };
            if slot.is_some() {
                return self.refuse(Error::Syntax);
            }
            match &m.value {
                Json::Str(t) => *slot = Some(t.as_slice()),
                _ => return self.refuse(Error::Syntax),
            }
        }
        match (code, amount) {
            (Some(c), Some(a)) => {
                let c = match self.currencies.parse(c) {
                    Ok(c) => c,
                    Err(error) => return self.refuse(error),
                };
                match AnyMoney::parse(c, a) {
                    Ok(m) => self.accept(m),
                    Err(error) => self.refuse(error),
                }
            }
            _ => self.refuse(Error::Syntax),
        }
    }
}

/// Sums of amounts in mixed currencies: one exact sum per currency, in the order each
/// currency was first added. Each sum is `AnyMoney::add`, so a sum never mixes currencies;
/// the only refusal is `money.overflow`, which leaves the totals unchanged.
pub struct Totals {
    sums: Vec<AnyMoney>,
}

impl Totals {
    pub fn new() -> Totals {
        Totals { sums: Vec::new() }
    }

    /// Adds `m` to the sum of its currency.
    pub fn add(&mut self, m: AnyMoney) -> Result<(), Error> {
        for slot in self.sums.iter_mut() {
            if slot.same_currency(m) {
                *slot = slot.add(m)?;
                return Ok(());
            }
        }
        self.sums.push(m);
        Ok(())
    }

    /// Adds a typed amount.
    pub fn add_typed<C: Currency>(&mut self, m: Money<C>) -> Result<(), Error> {
        self.add(m.to_any())
    }

    /// The sum for `c` (zero if nothing of `c` was added).
    pub fn get(&self, c: CurrencyInfo) -> AnyMoney {
        for m in &self.sums {
            if m.currency().same(c) {
                return *m;
            }
        }
        AnyMoney::zero(c)
    }

    /// The sum for `C`, typed.
    pub fn get_typed<C: Currency>(&self) -> Money<C> {
        match Money::<C>::from_any(self.get(C::info())) {
            Ok(m) => m,
            Err(_) => Money::<C>::zero(),
        }
    }

    /// One sum per currency added, in first-added order.
    pub fn sums(&self) -> &[AnyMoney] {
        &self.sums
    }
}
