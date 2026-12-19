//! The widget driver: a client island (`client_expr::Checked`) run through a scripted message
//! sequence with the server evaluator (`client_expr::step`, proved to equal its spec), and
//! its view rendered with `client_expr::render` and read as an HTML tree. This is the same
//! evaluator the differential tests compare with the browser's compiled JavaScript, so a
//! widget tested here behaves the same in the browser as far as that differential test shows.

use cascabel::client_expr::{effect_json, model_json, render, step, Arg, Checked, Message, Model, Payload, Value};
use cascabel::Html;

use crate::error::{ensure, Failure, KitError};
use crate::html::Doc;

pub struct Widget<'c> {
    checked: &'c Checked,
    model: Model,
    now: i64,
    effects: Vec<String>,
    calls: Vec<Vec<Value>>,
    trace: Vec<String>,
}

fn name_of(c: &Checked, i: usize) -> String {
    String::from_utf8_lossy(c.fields()[i].name.as_bytes()).to_string()
}

impl<'c> Widget<'c> {
    /// The island with a model of one value per declared field; `Widget` when they do not fit.
    pub fn new(checked: &'c Checked, values: Vec<Value>) -> Result<Widget<'c>, Failure> {
        match checked.model(values) {
            Some(model) => Ok(Widget { checked, model, now: 0, effects: Vec::new(), calls: Vec::new(), trace: Vec::new() }),
            None => Err(Failure::new(KitError::Widget, format!("the values do not fit island {}'s fields", String::from_utf8_lossy(checked.name().as_bytes())))),
        }
    }

    /// The fixed clock the next messages carry (milliseconds); never the wall clock.
    pub fn at(&mut self, now: i64) -> &mut Widget<'c> {
        self.now = now;
        self
    }

    /// Sends the message `name` with `arg`; `Message` when the island declares no such
    /// message or its payload is of another kind.
    pub fn send(&mut self, name: &str, arg: Arg) -> Result<&mut Widget<'c>, Failure> {
        let c = self.checked;
        let tag = match c.msgs().iter().position(|m| m.name.as_bytes() == name.as_bytes()) {
            Some(t) => t,
            None => return Err(Failure::new(KitError::Message, format!("island {} has no message {:?}", String::from_utf8_lossy(c.name().as_bytes()), name))),
        };
        let fits = matches!(
            (c.msgs()[tag].payload, &arg),
            (Payload::None, Arg::None) | (Payload::Int, Arg::Int(_)) | (Payload::Str, Arg::Str(_)) | (Payload::Rec(_), Arg::Rec(_)) | (Payload::Err, Arg::Err(_))
        );
        ensure(fits, KitError::Message, || format!("message {:?}: payload of another kind", name))?;
        let s = step(c, &self.model, &Message { tag: tag as u32, arg, now: self.now });
        self.effects = s.effects.iter().map(|e| String::from_utf8_lossy(&effect_json(c, *e)).to_string()).collect();
        self.calls = s.call_args.clone();
        self.model = s.model;
        self.trace.push(name.to_string());
        Ok(self)
    }

    /// Sends a message with no payload (a click).
    pub fn click(&mut self, name: &str) -> Result<&mut Widget<'c>, Failure> {
        self.send(name, Arg::None)
    }

    /// The value of field `name`.
    pub fn field(&self, name: &str) -> Option<&Value> {
        let i = (0..self.checked.fields().len()).find(|&i| name_of(self.checked, i) == name)?;
        self.model.values().get(i)
    }

    /// `Widget` unless field `name` equals `want`.
    pub fn expect_field(&self, name: &str, want: &Value) -> Result<(), Failure> {
        let got = self.field(name);
        let same = match (got, want) {
            (Some(Value::Int(a)), Value::Int(b)) => a == b,
            (Some(Value::Bool(a)), Value::Bool(b)) => a == b,
            (Some(Value::Str(a)), Value::Str(b)) => a == b,
            (Some(Value::Ints(a)), Value::Ints(b)) => a == b,
            (Some(Value::Strs(a)), Value::Strs(b)) => a == b,
            _ => false,
        };
        ensure(same, KitError::Widget, || format!("after {:?}: field {} is {}, expected {}", self.trace, name, self.model_json(), show(want)))
    }

    /// The effects of the last message, as the runtime's JSON (calls, reloads, refreshes).
    pub fn effects(&self) -> &[String] {
        &self.effects
    }

    /// The arguments of each call the last message made.
    pub fn calls(&self) -> &[Vec<Value>] {
        &self.calls
    }

    /// The model as JSON, for failure details and reports.
    pub fn model_json(&self) -> String {
        String::from_utf8_lossy(&model_json(self.checked, &self.model)).to_string()
    }

    /// The rendered view (each slot empty), as an HTML tree.
    pub fn view(&self) -> Result<Doc, Failure> {
        let slots: Vec<Html> = (0..16).map(|_| Html::empty()).collect();
        let html = render(self.checked, &self.model, slots);
        Doc::parse(html.as_bytes())
    }

    /// The messages sent so far.
    pub fn trace(&self) -> &[String] {
        &self.trace
    }
}

fn show(v: &Value) -> String {
    match v {
        Value::Int(i) => i.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Str(s) => format!("{:?}", String::from_utf8_lossy(s)),
        Value::Ints(xs) => format!("{:?}", xs),
        Value::Strs(xs) => format!("{} strings", xs.len()),
    }
}
