//! Results and the reviewable plan, as Markdown for people and JSON for tools (encoded with
//! `cascabel_json`'s proved encoder).
//!
//! `Report`: every case with its outcome and counterexample. `Plan` + `describe`: what the
//! test suite declares (entities and which of their fields are in bounds by construction,
//! the policy matrix's coverage, principals, widget scripts, properties), so a reviewer reads
//! what is tested without reading the tests.

use cascabel::cascabel_json::{encode, Json, Member, Number};

use crate::error::{Failure, KitError};
use crate::factory::Factory;
use crate::matrix::{Matrix, Principal};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CaseOutcome {
    Pass,
    Fail,
    /// Not run, with a reason (an unprobed registration); never counted as a pass.
    Skip,
}

impl CaseOutcome {
    pub fn code(self) -> &'static str {
        match self {
            CaseOutcome::Pass => "pass",
            CaseOutcome::Fail => "fail",
            CaseOutcome::Skip => "skip",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Case {
    pub name: String,
    pub outcome: CaseOutcome,
    pub error: Option<KitError>,
    pub counterexample: String,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub suite: String,
    pub cases: Vec<Case>,
}

fn s(text: &str) -> Json {
    Json::Str(text.as_bytes().to_vec())
}

fn n(v: u64) -> Json {
    Json::Number(Number::from_u64(v))
}

fn obj(members: Vec<(&str, Json)>) -> Json {
    Json::Object(members.into_iter().map(|(k, v)| Member { key: k.as_bytes().to_vec(), value: v }).collect())
}

fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

impl Report {
    pub fn new(suite: &str) -> Report {
        Report { suite: suite.to_string(), cases: Vec::new() }
    }

    /// Runs one case: `f` returns `Ok` or the failure with its counterexample.
    pub fn case(&mut self, name: &str, f: impl FnOnce() -> Result<(), Failure>) {
        let (outcome, error, counterexample) = match f() {
            Ok(()) => (CaseOutcome::Pass, None, String::new()),
            Err(failure) => (CaseOutcome::Fail, Some(failure.error), failure.detail),
        };
        self.cases.push(Case { name: name.to_string(), outcome, error, counterexample });
    }

    /// A case that holds when `ok`.
    pub fn check(&mut self, name: &str, ok: bool) {
        self.case(name, || if ok { Ok(()) } else { Err(Failure::new(KitError::Content, "condition false".to_string())) });
    }

    pub fn fail(&mut self, name: &str, failure: Failure) {
        self.cases.push(Case { name: name.to_string(), outcome: CaseOutcome::Fail, error: Some(failure.error), counterexample: failure.detail });
    }

    pub fn skip(&mut self, name: &str, error: KitError, why: &str) {
        self.cases.push(Case { name: name.to_string(), outcome: CaseOutcome::Skip, error: Some(error), counterexample: why.to_string() });
    }

    pub fn count(&self, outcome: CaseOutcome) -> usize {
        self.cases.iter().filter(|c| c.outcome == outcome).count()
    }

    /// 0 when no case failed, 1 otherwise (skips do not fail a run, and are listed).
    pub fn exit_code(&self) -> i32 {
        if self.count(CaseOutcome::Fail) == 0 { 0 } else { 1 }
    }

    pub fn summary(&self) -> String {
        format!("{}: {} passed, {} failed, {} skipped", self.suite, self.count(CaseOutcome::Pass), self.count(CaseOutcome::Fail), self.count(CaseOutcome::Skip))
    }

    /// `{"suite", "passed", "failed", "skipped", "cases": [{"name","outcome","error","counterexample"}]}`.
    pub fn to_json(&self) -> Vec<u8> {
        let cases = self
            .cases
            .iter()
            .map(|c| {
                obj(vec![
                    ("name", s(&c.name)),
                    ("outcome", s(c.outcome.code())),
                    ("error", match c.error { Some(e) => s(e.code()), None => Json::Null }),
                    ("counterexample", s(&c.counterexample)),
                ])
            })
            .collect();
        encode(&obj(vec![
            ("suite", s(&self.suite)),
            ("passed", n(self.count(CaseOutcome::Pass) as u64)),
            ("failed", n(self.count(CaseOutcome::Fail) as u64)),
            ("skipped", n(self.count(CaseOutcome::Skip) as u64)),
            ("cases", Json::Array(cases)),
        ]))
    }

    /// Failures and skips as a table (passes are counted, not listed).
    pub fn to_markdown(&self) -> String {
        let mut out = format!("## {}\n\n{}\n\n", self.suite, self.summary());
        let bad: Vec<&Case> = self.cases.iter().filter(|c| c.outcome != CaseOutcome::Pass).collect();
        if !bad.is_empty() {
            out.push_str("| case | outcome | code | counterexample |\n|---|---|---|---|\n");
            for c in bad {
                out.push_str(&format!("| {} | {} | {} | {} |\n", cell(&c.name), c.outcome.code(), c.error.map(|e| e.code()).unwrap_or(""), cell(&c.counterexample)));
            }
        }
        out
    }
}

/// What a test suite declares, for review.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub suite: String,
    /// Entity, then each field with its type and whether its generated values are in bounds
    /// by the generator's own proved contract (else by the proved `conforms` filter only).
    pub entities: Vec<(String, Vec<(String, String, bool)>)>,
    pub registrations: Vec<(String, String, bool)>,
    pub principals: Vec<(String, String, u64)>,
    pub widgets: Vec<(String, Vec<String>)>,
    pub properties: Vec<String>,
}

impl Plan {
    pub fn new(suite: &str) -> Plan {
        Plan { suite: suite.to_string(), ..Plan::default() }
    }

    pub fn entity(mut self, f: &Factory) -> Plan {
        let proved = f.by_construction();
        let fields = f.def().fields.iter().map(|fd| (fd.name.clone(), type_text(&fd.ty, fd.nullable), proved.contains(&fd.name))).collect();
        self.entities.push((f.def().name.clone(), fields));
        self
    }

    pub fn matrix<S>(mut self, m: &Matrix<S>) -> Plan {
        self.registrations = m.coverage();
        self.principals = m.principals().iter().map(|p: &Principal| (p.user.to_string(), p.role.to_string(), p.account)).collect();
        self
    }

    pub fn widget(mut self, island: &str, script: &[&str]) -> Plan {
        self.widgets.push((island.to_string(), script.iter().map(|x| x.to_string()).collect()));
        self
    }

    pub fn property(mut self, what: &str) -> Plan {
        self.properties.push(what.to_string());
        self
    }
}

fn type_text(ty: &db_schema::FieldType, nullable: bool) -> String {
    use db_schema::FieldType as T;
    let t = match ty {
        T::Int { min, max } => format!("Int {}..={}", min, max),
        T::Bool => "Bool".to_string(),
        T::Real => "Real".to_string(),
        T::Text { min_len, max_len } => format!("Text {}..={} bytes", min_len, max_len),
        T::Blob { max_len } => format!("Blob ..={} bytes", max_len),
        T::Enum { names } => format!("Enum [{}]", names.join(", ")),
        T::Ref { entity, .. } => format!("Ref {}", entity),
    };
    if nullable { format!("{}, nullable", t) } else { t }
}

/// The plan as a Markdown table and as JSON.
pub struct Description {
    pub markdown: String,
    pub json: Vec<u8>,
}

/// Renders `plan`: what is generated, what is matrix-tested (and what is NOT), which widget
/// scripts run, which properties are checked.
pub fn describe(plan: &Plan) -> Description {
    let mut md = format!("# Test plan: {}\n\n", plan.suite);
    for (entity, fields) in plan.entities.iter() {
        md.push_str(&format!("## Factory `{}`\n\n| field | type | in bounds |\n|---|---|---|\n", entity));
        for (name, ty, proved) in fields.iter() {
            md.push_str(&format!("| {} | {} | {} |\n", name, cell(ty), if *proved { "by construction (proved)" } else { "by the conforms filter (proved)" }));
        }
        md.push('\n');
    }
    if !plan.registrations.is_empty() {
        md.push_str("## Policy matrix\n\n| registration | rule | tested |\n|---|---|---|\n");
        for (key, rule, probed) in plan.registrations.iter() {
            md.push_str(&format!("| `{}` | {} | {} |\n", key, cell(rule), if *probed { "yes" } else { "**no**" }));
        }
        md.push_str("\n| principal | role | account |\n|---|---|---|\n");
        for (u, r, a) in plan.principals.iter() {
            md.push_str(&format!("| {} | {} | {} |\n", u, r, a));
        }
        md.push('\n');
    }
    if !plan.widgets.is_empty() {
        md.push_str("## Widget scripts\n\n| island | messages |\n|---|---|\n");
        for (island, script) in plan.widgets.iter() {
            md.push_str(&format!("| {} | {} |\n", island, script.join(" → ")));
        }
        md.push('\n');
    }
    if !plan.properties.is_empty() {
        md.push_str("## Properties\n\n");
        for p in plan.properties.iter() {
            md.push_str(&format!("- {}\n", p));
        }
    }
    let json = obj(vec![
        ("suite", s(&plan.suite)),
        (
            "entities",
            Json::Array(
                plan.entities
                    .iter()
                    .map(|(e, fs)| {
                        obj(vec![
                            ("entity", s(e)),
                            ("fields", Json::Array(fs.iter().map(|(f, t, p)| obj(vec![("field", s(f)), ("type", s(t)), ("in_bounds_by_construction", Json::Bool(*p))])).collect())),
                        ])
                    })
                    .collect(),
            ),
        ),
        ("registrations", Json::Array(plan.registrations.iter().map(|(k, r, p)| obj(vec![("registration", s(k)), ("rule", s(r)), ("tested", Json::Bool(*p))])).collect())),
        ("principals", Json::Array(plan.principals.iter().map(|(u, r, a)| obj(vec![("user", s(u)), ("role", s(r)), ("account", n(*a))])).collect())),
        ("widgets", Json::Array(plan.widgets.iter().map(|(i, sc)| obj(vec![("island", s(i)), ("messages", Json::Array(sc.iter().map(|m| s(m)).collect()))])).collect())),
        ("properties", Json::Array(plan.properties.iter().map(|p| s(p)).collect())),
    ]);
    Description { markdown: md, json: encode(&json) }
}
