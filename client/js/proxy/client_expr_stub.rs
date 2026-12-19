// STUB of crate `client_expr`, written by the client_js lane ONLY so that
// client_js and tests/gen_traces.rs can be compiled and run under the rustc
// proxy before the real crate exists. Plain Rust, not Rattle; it is not the
// deliverable of any lane and does no checking beyond computing types/needs.
//
// It follows DESIGN.md §4.1/§4.2/§4.4/§4.5 signatures for the parts that
// client_js and gen_traces use. Evaluation follows §4.5 and §6.2.
#![allow(dead_code)]

use cascabel_core::{push_json_string, AttrName, Attrs, Flag, Href, Html, Tag, UrlAttr, VoidTag};

pub const MAX_INT: i64 = 9007199254740991;
pub const MAX_NODES: usize = 4096;
pub const MAX_DEPTH: usize = 64;
pub const MIN_INTERVAL_MS: u32 = 50;
pub const NEED_MSG: u8 = 1;
pub const NEED_ITEM_INT: u8 = 2;
pub const NEED_ITEM_STR: u8 = 4;
pub const NEED_INDEX: u8 = 8;

#[derive(Clone, Copy, PartialEq, Debug)] pub enum Ty { Int, Bool, Str, Ints, Strs }
#[derive(Clone, Copy, PartialEq, Debug)] pub enum Payload { None, Int, Str }
#[derive(Clone, Copy, Debug)] pub enum UnOp { Not, Neg, Show, Pad2, IsEmpty, Len }
#[derive(Clone, Copy, Debug)] pub enum BinOp { Add, Sub, Mul, Div, Rem, Min, Max, Lt, Le, Gt, Ge, Eq, Ne, And, Or, Concat, Push, RemoveAt, Nth }
#[derive(Clone, Copy, Debug)] pub enum Node {
    Int(i64), Bool(bool), Str(u32), EmptyInts, EmptyStrs, Field(u32), Now, ArgInt, ArgStr, ItemInt, ItemStr, Index,
    Un(UnOp, u32), Bin(BinOp, u32, u32), If(u32, u32, u32),
}
#[derive(Clone, Copy)] pub enum Event { Click, Input, Submit }
#[derive(Clone, Copy)] pub enum Key { Index, Item }
#[derive(Clone, Copy)] pub enum Token { Open(Tag, u32, u32), Close, Void(VoidTag, u32, u32), Slot(Tag, u32, u32), Text(u32), When(u32), EndWhen, Each(u32, Key), EndEach }
#[derive(Clone, Copy)] pub enum AttrSpec { Static(AttrName, u32), Dyn(AttrName, u32), Flag(Flag, u32), Url(UrlAttr, u32), Id(u32), On(Event, u32) }
#[derive(Clone, Copy)] pub struct SetSpec { pub field: u32, pub value: u32 }
#[derive(Clone, Copy)] pub enum EffectSpec { Refresh { form: u32, target: u32, ok: i32, fail: i32 } }
#[derive(Clone, Copy)] pub struct Arm { pub sets_start: u32, pub sets_count: u32, pub effects_start: u32, pub effects_count: u32 }
#[derive(Clone, Copy)] pub struct SubSpec { pub interval_ms: u32, pub active: u32, pub msg: u32 }

#[derive(Clone)] pub struct Name { bytes: Vec<u8> }
impl Name {
    pub fn new(text: &[u8]) -> Option<Name> {
        if text.is_empty() || text.len() > 32 || !(b'a'..=b'z').contains(&text[0]) { return None; }
        if !text.iter().all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') { return None; }
        Some(Name { bytes: text.to_vec() })
    }
    pub fn as_bytes(&self) -> &[u8] { &self.bytes }
}
#[derive(Clone, Debug, PartialEq)] pub enum Value { Int(i64), Bool(bool), Str(Vec<u8>), Ints(Vec<i64>), Strs(Vec<Vec<u8>>) }
#[derive(Clone)] pub enum Arg { None, Int(i64), Str(Vec<u8>) }
#[derive(Clone)] pub struct Message { pub tag: u32, pub arg: Arg, pub now: i64 }
#[derive(Clone)] pub struct FieldDecl { pub name: Name, pub ty: Ty }
#[derive(Clone)] pub struct MsgDecl { pub name: Name, pub payload: Payload }

#[derive(Clone, Copy)] pub struct EInt { id: u32 }
#[derive(Clone, Copy)] pub struct EBool { id: u32 }
#[derive(Clone, Copy)] pub struct EStr { id: u32 }
#[derive(Clone, Copy)] pub struct EInts { id: u32 }
#[derive(Clone, Copy)] pub struct EStrs { id: u32 }
#[derive(Clone, Copy)] pub struct FInt { ix: u32 }
#[derive(Clone, Copy)] pub struct FBool { ix: u32 }
#[derive(Clone, Copy)] pub struct FStr { ix: u32 }
#[derive(Clone, Copy)] pub struct FInts { ix: u32 }
#[derive(Clone, Copy)] pub struct FStrs { ix: u32 }
#[derive(Clone, Copy)] pub struct Msg { tag: u32 }
#[derive(Clone, Copy)] pub struct MsgInt { tag: u32 }
#[derive(Clone, Copy)] pub struct MsgStr { tag: u32 }
#[derive(Clone, Copy)] pub struct MsgTag { tag: u32 }
impl Msg { pub fn tag(self) -> MsgTag { MsgTag { tag: self.tag } } }
impl MsgInt { pub fn tag(self) -> MsgTag { MsgTag { tag: self.tag } } }
impl MsgStr { pub fn tag(self) -> MsgTag { MsgTag { tag: self.tag } } }
#[derive(Clone, Copy)] pub struct Set { spec: SetSpec }
#[derive(Clone, Copy)] pub struct Effect { spec: EffectSpec }
#[derive(Clone, Copy)] pub struct Attr { spec: AttrSpec }
pub struct View { tokens: Vec<Token> }

#[derive(Clone, Copy, Debug)] pub enum CheckError { TooLarge, BadHandle, IntOutOfRange, DuplicateName, DuplicateArm, DuplicateId, IllTyped, NeedNotMet, BadView, BadEvent, BadInterval, BadEffect }

pub struct Builder {
    name: Name, fields: Vec<FieldDecl>, msgs: Vec<MsgDecl>, nodes: Vec<Node>, strings: Vec<Vec<u8>>,
    hrefs: Vec<Href>, ids: Vec<Name>, attrs: Vec<AttrSpec>, arms: Vec<Option<(Vec<SetSpec>, Vec<EffectSpec>)>>,
    subs: Vec<SubSpec>, mount: i32,
}

macro_rules! leaf { ($f:ident, $h:ident, $node:expr) => { pub fn $f(&mut self) -> $h { $h { id: self.node($node) } } } }
macro_rules! bin { ($f:ident, $a:ident, $r:ident, $op:expr) => { pub fn $f(&mut self, a: $a, b: $a) -> $r { $r { id: self.node(Node::Bin($op, a.id, b.id)) } } } }

impl Builder {
    pub fn new(name: Name) -> Builder {
        Builder { name, fields: vec![], msgs: vec![], nodes: vec![], strings: vec![], hrefs: vec![], ids: vec![], attrs: vec![], arms: vec![], subs: vec![], mount: -1 }
    }
    fn node(&mut self, n: Node) -> u32 { self.nodes.push(n); (self.nodes.len() - 1) as u32 }
    fn field(&mut self, name: Name, ty: Ty) -> u32 { self.fields.push(FieldDecl { name, ty }); (self.fields.len() - 1) as u32 }
    fn message(&mut self, name: Name, payload: Payload) -> u32 { self.msgs.push(MsgDecl { name, payload }); self.arms.push(None); (self.msgs.len() - 1) as u32 }
    fn string(&mut self, text: &[u8]) -> u32 { self.strings.push(text.to_vec()); (self.strings.len() - 1) as u32 }
    fn id_ix(&mut self, id: &Name) -> u32 {
        if let Some(i) = self.ids.iter().position(|n| n.as_bytes() == id.as_bytes()) { return i as u32; }
        self.ids.push(id.clone()); (self.ids.len() - 1) as u32
    }
    pub fn field_int(&mut self, name: Name) -> FInt { FInt { ix: self.field(name, Ty::Int) } }
    pub fn field_bool(&mut self, name: Name) -> FBool { FBool { ix: self.field(name, Ty::Bool) } }
    pub fn field_str(&mut self, name: Name) -> FStr { FStr { ix: self.field(name, Ty::Str) } }
    pub fn field_ints(&mut self, name: Name) -> FInts { FInts { ix: self.field(name, Ty::Ints) } }
    pub fn field_strs(&mut self, name: Name) -> FStrs { FStrs { ix: self.field(name, Ty::Strs) } }
    pub fn msg(&mut self, name: Name) -> Msg { Msg { tag: self.message(name, Payload::None) } }
    pub fn msg_int(&mut self, name: Name) -> MsgInt { MsgInt { tag: self.message(name, Payload::Int) } }
    pub fn msg_str(&mut self, name: Name) -> MsgStr { MsgStr { tag: self.message(name, Payload::Str) } }
    pub fn int(&mut self, n: i64) -> EInt { EInt { id: self.node(Node::Int(n)) } }
    pub fn bool(&mut self, b: bool) -> EBool { EBool { id: self.node(Node::Bool(b)) } }
    pub fn str(&mut self, text: &[u8]) -> EStr { let s = self.string(text); EStr { id: self.node(Node::Str(s)) } }
    leaf!(empty_ints, EInts, Node::EmptyInts);
    leaf!(empty_strs, EStrs, Node::EmptyStrs);
    leaf!(now, EInt, Node::Now);
    leaf!(item_int, EInt, Node::ItemInt);
    leaf!(item_str, EStr, Node::ItemStr);
    leaf!(index, EInt, Node::Index);
    pub fn get_int(&mut self, f: FInt) -> EInt { EInt { id: self.node(Node::Field(f.ix)) } }
    pub fn get_bool(&mut self, f: FBool) -> EBool { EBool { id: self.node(Node::Field(f.ix)) } }
    pub fn get_str(&mut self, f: FStr) -> EStr { EStr { id: self.node(Node::Field(f.ix)) } }
    pub fn get_ints(&mut self, f: FInts) -> EInts { EInts { id: self.node(Node::Field(f.ix)) } }
    pub fn get_strs(&mut self, f: FStrs) -> EStrs { EStrs { id: self.node(Node::Field(f.ix)) } }
    pub fn arg_int(&mut self, _m: MsgInt) -> EInt { EInt { id: self.node(Node::ArgInt) } }
    pub fn arg_str(&mut self, _m: MsgStr) -> EStr { EStr { id: self.node(Node::ArgStr) } }
    bin!(add, EInt, EInt, BinOp::Add);
    bin!(sub, EInt, EInt, BinOp::Sub);
    bin!(mul, EInt, EInt, BinOp::Mul);
    bin!(div, EInt, EInt, BinOp::Div);
    bin!(rem, EInt, EInt, BinOp::Rem);
    bin!(min, EInt, EInt, BinOp::Min);
    bin!(max, EInt, EInt, BinOp::Max);
    bin!(lt, EInt, EBool, BinOp::Lt);
    bin!(le, EInt, EBool, BinOp::Le);
    bin!(gt, EInt, EBool, BinOp::Gt);
    bin!(ge, EInt, EBool, BinOp::Ge);
    bin!(eq_int, EInt, EBool, BinOp::Eq);
    bin!(ne_int, EInt, EBool, BinOp::Ne);
    bin!(eq_str, EStr, EBool, BinOp::Eq);
    bin!(ne_str, EStr, EBool, BinOp::Ne);
    bin!(eq_bool, EBool, EBool, BinOp::Eq);
    bin!(ne_bool, EBool, EBool, BinOp::Ne);
    bin!(and, EBool, EBool, BinOp::And);
    bin!(or, EBool, EBool, BinOp::Or);
    bin!(concat, EStr, EStr, BinOp::Concat);
    pub fn neg(&mut self, a: EInt) -> EInt { EInt { id: self.node(Node::Un(UnOp::Neg, a.id)) } }
    pub fn not(&mut self, a: EBool) -> EBool { EBool { id: self.node(Node::Un(UnOp::Not, a.id)) } }
    pub fn show(&mut self, a: EInt) -> EStr { EStr { id: self.node(Node::Un(UnOp::Show, a.id)) } }
    pub fn pad2(&mut self, a: EInt) -> EStr { EStr { id: self.node(Node::Un(UnOp::Pad2, a.id)) } }
    pub fn is_empty(&mut self, a: EStr) -> EBool { EBool { id: self.node(Node::Un(UnOp::IsEmpty, a.id)) } }
    pub fn len_ints(&mut self, a: EInts) -> EInt { EInt { id: self.node(Node::Un(UnOp::Len, a.id)) } }
    pub fn len_strs(&mut self, a: EStrs) -> EInt { EInt { id: self.node(Node::Un(UnOp::Len, a.id)) } }
    pub fn if_int(&mut self, c: EBool, a: EInt, b: EInt) -> EInt { EInt { id: self.node(Node::If(c.id, a.id, b.id)) } }
    pub fn if_bool(&mut self, c: EBool, a: EBool, b: EBool) -> EBool { EBool { id: self.node(Node::If(c.id, a.id, b.id)) } }
    pub fn if_str(&mut self, c: EBool, a: EStr, b: EStr) -> EStr { EStr { id: self.node(Node::If(c.id, a.id, b.id)) } }
    pub fn push_int(&mut self, a: EInts, x: EInt) -> EInts { EInts { id: self.node(Node::Bin(BinOp::Push, a.id, x.id)) } }
    pub fn push_str(&mut self, a: EStrs, x: EStr) -> EStrs { EStrs { id: self.node(Node::Bin(BinOp::Push, a.id, x.id)) } }
    pub fn remove_int(&mut self, a: EInts, i: EInt) -> EInts { EInts { id: self.node(Node::Bin(BinOp::RemoveAt, a.id, i.id)) } }
    pub fn remove_str(&mut self, a: EStrs, i: EInt) -> EStrs { EStrs { id: self.node(Node::Bin(BinOp::RemoveAt, a.id, i.id)) } }
    pub fn nth_int(&mut self, a: EInts, i: EInt) -> EInt { EInt { id: self.node(Node::Bin(BinOp::Nth, a.id, i.id)) } }
    pub fn nth_str(&mut self, a: EStrs, i: EInt) -> EStr { EStr { id: self.node(Node::Bin(BinOp::Nth, a.id, i.id)) } }
    pub fn set_int(&mut self, f: FInt, v: EInt) -> Set { Set { spec: SetSpec { field: f.ix, value: v.id } } }
    pub fn set_bool(&mut self, f: FBool, v: EBool) -> Set { Set { spec: SetSpec { field: f.ix, value: v.id } } }
    pub fn set_str(&mut self, f: FStr, v: EStr) -> Set { Set { spec: SetSpec { field: f.ix, value: v.id } } }
    pub fn set_ints(&mut self, f: FInts, v: EInts) -> Set { Set { spec: SetSpec { field: f.ix, value: v.id } } }
    pub fn set_strs(&mut self, f: FStrs, v: EStrs) -> Set { Set { spec: SetSpec { field: f.ix, value: v.id } } }
    pub fn refresh(&mut self, form: &Name, target: &Name, ok: Option<MsgTag>, fail: Option<MsgTag>) -> Effect {
        let form = self.id_ix(form);
        let target = self.id_ix(target);
        Effect { spec: EffectSpec::Refresh { form, target, ok: ok.map_or(-1, |m| m.tag as i32), fail: fail.map_or(-1, |m| m.tag as i32) } }
    }
    pub fn on(&mut self, msg: MsgTag, sets: Vec<Set>, effects: Vec<Effect>) {
        self.arms[msg.tag as usize] = Some((sets.iter().map(|s| s.spec).collect(), effects.iter().map(|e| e.spec).collect()));
    }
    pub fn every(&mut self, interval_ms: u32, active: EBool, msg: Msg) { self.subs.push(SubSpec { interval_ms, active: active.id, msg: msg.tag }); }
    pub fn on_mount(&mut self, msg: Msg) { self.mount = msg.tag as i32; }
    pub fn attr(&mut self, name: AttrName, value: &[u8]) -> Attr { let s = self.string(value); Attr { spec: AttrSpec::Static(name, s) } }
    pub fn attr_dyn(&mut self, name: AttrName, value: EStr) -> Attr { Attr { spec: AttrSpec::Dyn(name, value.id) } }
    pub fn flag(&mut self, flag: Flag, on: EBool) -> Attr { Attr { spec: AttrSpec::Flag(flag, on.id) } }
    pub fn url(&mut self, name: UrlAttr, href: &Href) -> Attr { self.hrefs.push(href.clone()); Attr { spec: AttrSpec::Url(name, (self.hrefs.len() - 1) as u32) } }
    pub fn id(&mut self, id: &Name) -> Attr { let i = self.id_ix(id); Attr { spec: AttrSpec::Id(i) } }
    pub fn on_click(&mut self, msg: Msg) -> Attr { Attr { spec: AttrSpec::On(Event::Click, msg.tag) } }
    pub fn on_submit(&mut self, msg: Msg) -> Attr { Attr { spec: AttrSpec::On(Event::Submit, msg.tag) } }
    pub fn on_input(&mut self, msg: MsgStr) -> Attr { Attr { spec: AttrSpec::On(Event::Input, msg.tag) } }
    fn attr_run(&mut self, attrs: Vec<Attr>) -> (u32, u32) {
        let start = self.attrs.len() as u32;
        for a in &attrs { self.attrs.push(a.spec); }
        (start, attrs.len() as u32)
    }
    pub fn el(&mut self, tag: Tag, attrs: Vec<Attr>, children: Vec<View>) -> View {
        let (s, n) = self.attr_run(attrs);
        let mut tokens = vec![Token::Open(tag, s, n)];
        for c in children { tokens.extend(c.tokens); }
        tokens.push(Token::Close);
        View { tokens }
    }
    pub fn void(&mut self, tag: VoidTag, attrs: Vec<Attr>) -> View { let (s, n) = self.attr_run(attrs); View { tokens: vec![Token::Void(tag, s, n)] } }
    pub fn slot(&mut self, tag: Tag, attrs: Vec<Attr>) -> View { let (s, n) = self.attr_run(attrs); View { tokens: vec![Token::Slot(tag, s, n)] } }
    pub fn text(&mut self, value: EStr) -> View { View { tokens: vec![Token::Text(value.id)] } }
    pub fn when(&mut self, cond: EBool, children: Vec<View>) -> View {
        let mut tokens = vec![Token::When(cond.id)];
        for c in children { tokens.extend(c.tokens); }
        tokens.push(Token::EndWhen);
        View { tokens }
    }
    pub fn each_int(&mut self, list: EInts, key: Key, body: View) -> View {
        let mut tokens = vec![Token::Each(list.id, key)];
        tokens.extend(body.tokens);
        tokens.push(Token::EndEach);
        View { tokens }
    }
    pub fn each_str(&mut self, list: EStrs, key: Key, body: View) -> View {
        let mut tokens = vec![Token::Each(list.id, key)];
        tokens.extend(body.tokens);
        tokens.push(Token::EndEach);
        View { tokens }
    }
    /// STUB: computes types and needs; checks almost nothing.
    pub fn finish(self, view: View) -> Result<Checked, CheckError> {
        let mut types = Vec::new();
        let mut needs: Vec<u8> = Vec::new();
        for (i, n) in self.nodes.iter().enumerate() {
            let (t, nd) = match *n {
                Node::Int(v) => { if v.abs() > MAX_INT { return Err(CheckError::IntOutOfRange); } (Ty::Int, 0) }
                Node::Bool(_) => (Ty::Bool, 0),
                Node::Str(_) => (Ty::Str, 0),
                Node::EmptyInts => (Ty::Ints, 0),
                Node::EmptyStrs => (Ty::Strs, 0),
                Node::Field(f) => (self.fields[f as usize].ty, 0),
                Node::Now | Node::ArgInt => (Ty::Int, NEED_MSG),
                Node::ArgStr => (Ty::Str, NEED_MSG),
                Node::ItemInt => (Ty::Int, NEED_ITEM_INT),
                Node::ItemStr => (Ty::Str, NEED_ITEM_STR),
                Node::Index => (Ty::Int, NEED_INDEX),
                Node::Un(op, a) => {
                    if a as usize >= i { return Err(CheckError::BadHandle); }
                    let t = match op { UnOp::Not | UnOp::IsEmpty => Ty::Bool, UnOp::Neg | UnOp::Len => Ty::Int, UnOp::Show | UnOp::Pad2 => Ty::Str };
                    (t, needs[a as usize])
                }
                Node::Bin(op, a, b) => {
                    if a as usize >= i || b as usize >= i { return Err(CheckError::BadHandle); }
                    let ta = types[a as usize];
                    let t = match op {
                        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem | BinOp::Min | BinOp::Max => Ty::Int,
                        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne | BinOp::And | BinOp::Or => Ty::Bool,
                        BinOp::Concat => Ty::Str,
                        BinOp::Push | BinOp::RemoveAt => ta,
                        BinOp::Nth => if ta == Ty::Ints { Ty::Int } else { Ty::Str },
                    };
                    (t, needs[a as usize] | needs[b as usize])
                }
                Node::If(c, a, b) => {
                    if c as usize >= i || a as usize >= i || b as usize >= i { return Err(CheckError::BadHandle); }
                    (types[a as usize], needs[c as usize] | needs[a as usize] | needs[b as usize])
                }
            };
            types.push(t);
            needs.push(nd);
        }
        let mut arms = Vec::new();
        let mut sets = Vec::new();
        let mut effects = Vec::new();
        for a in self.arms {
            let (s, e) = a.unwrap_or((vec![], vec![]));
            arms.push(Arm { sets_start: sets.len() as u32, sets_count: s.len() as u32, effects_start: effects.len() as u32, effects_count: e.len() as u32 });
            sets.extend(s);
            effects.extend(e);
        }
        Ok(Checked {
            name: self.name, fields: self.fields, msgs: self.msgs, nodes: self.nodes, types, needs, strings: self.strings,
            hrefs: self.hrefs, ids: self.ids, arms, sets, effects, subs: self.subs, mount: self.mount, tokens: view.tokens, attrs: self.attrs,
        })
    }
}

pub struct Checked {
    name: Name, fields: Vec<FieldDecl>, msgs: Vec<MsgDecl>, nodes: Vec<Node>, types: Vec<Ty>, needs: Vec<u8>,
    strings: Vec<Vec<u8>>, hrefs: Vec<Href>, ids: Vec<Name>, arms: Vec<Arm>, sets: Vec<SetSpec>, effects: Vec<EffectSpec>,
    subs: Vec<SubSpec>, mount: i32, tokens: Vec<Token>, attrs: Vec<AttrSpec>,
}
impl Checked {
    pub fn name(&self) -> &Name { &self.name }
    pub fn fields(&self) -> &[FieldDecl] { &self.fields }
    pub fn msgs(&self) -> &[MsgDecl] { &self.msgs }
    pub fn nodes(&self) -> &[Node] { &self.nodes }
    pub fn types(&self) -> &[Ty] { &self.types }
    pub fn needs(&self) -> &[u8] { &self.needs }
    pub fn strings(&self) -> &[Vec<u8>] { &self.strings }
    pub fn hrefs(&self) -> &[Href] { &self.hrefs }
    pub fn ids(&self) -> &[Name] { &self.ids }
    pub fn arms(&self) -> &[Arm] { &self.arms }
    pub fn sets(&self) -> &[SetSpec] { &self.sets }
    pub fn effects(&self) -> &[EffectSpec] { &self.effects }
    pub fn subs(&self) -> &[SubSpec] { &self.subs }
    pub fn mount(&self) -> i32 { self.mount }
    pub fn tokens(&self) -> &[Token] { &self.tokens }
    pub fn attrs(&self) -> &[AttrSpec] { &self.attrs }
    pub fn model(&self, values: Vec<Value>) -> Option<Model> {
        if values.len() != self.fields.len() { return None; }
        let mut out = Vec::new();
        for (v, f) in values.into_iter().zip(self.fields.iter()) {
            let ok = matches!((&v, f.ty), (Value::Int(_), Ty::Int) | (Value::Bool(_), Ty::Bool) | (Value::Str(_), Ty::Str) | (Value::Ints(_), Ty::Ints) | (Value::Strs(_), Ty::Strs));
            if !ok { return None; }
            out.push(match v { Value::Int(n) => Value::Int(clamp(n as i128)), Value::Ints(xs) => Value::Ints(xs.into_iter().map(|n| clamp(n as i128)).collect()), o => o });
        }
        Some(Model { values: out })
    }
}
#[derive(Clone)] pub struct Model { values: Vec<Value> }
impl Model { pub fn values(&self) -> &[Value] { &self.values } }
pub struct Step { pub model: Model, pub effects: Vec<EffectSpec> }

// ---------------------------------------------------------------------------
// Evaluator (§4.5, §6.2), forward over nodes.
// ---------------------------------------------------------------------------

fn clamp(x: i128) -> i64 { x.clamp(-(MAX_INT as i128), MAX_INT as i128) as i64 }
fn pad2(a: i64) -> Vec<u8> {
    if a < 0 { let mut v = b"-".to_vec(); v.extend(pad2(-a)); return v; }
    if a < 10 { format!("0{}", a).into_bytes() } else { a.to_string().into_bytes() }
}
struct Ctx<'a> { msg: Option<&'a Message>, item: Value, index: i64 }

fn eval_all(c: &Checked, m: &Model, cx: &Ctx) -> Vec<Value> {
    let mut v: Vec<Value> = Vec::with_capacity(c.nodes.len());
    for (i, n) in c.nodes.iter().enumerate() {
        let int = |j: u32, v: &Vec<Value>| match &v[j as usize] { Value::Int(x) => *x, _ => 0 };
        let boo = |j: u32, v: &Vec<Value>| match &v[j as usize] { Value::Bool(x) => *x, _ => false };
        let r = match *n {
            Node::Int(x) => Value::Int(x),
            Node::Bool(b) => Value::Bool(b),
            Node::Str(s) => Value::Str(c.strings[s as usize].clone()),
            Node::EmptyInts => Value::Ints(vec![]),
            Node::EmptyStrs => Value::Strs(vec![]),
            Node::Field(f) => m.values[f as usize].clone(),
            Node::Now => Value::Int(cx.msg.map_or(0, |m| clamp(m.now as i128))),
            Node::ArgInt => Value::Int(match cx.msg.map(|m| &m.arg) { Some(Arg::Int(x)) => clamp(*x as i128), _ => 0 }),
            Node::ArgStr => Value::Str(match cx.msg.map(|m| &m.arg) { Some(Arg::Str(s)) => s.clone(), _ => vec![] }),
            Node::ItemInt => match &cx.item { Value::Int(x) => Value::Int(*x), _ => Value::Int(0) },
            Node::ItemStr => match &cx.item { Value::Str(x) => Value::Str(x.clone()), _ => Value::Str(vec![]) },
            Node::Index => Value::Int(cx.index),
            Node::Un(op, a) => match op {
                UnOp::Not => Value::Bool(!boo(a, &v)),
                UnOp::Neg => Value::Int(clamp(-(int(a, &v) as i128))),
                UnOp::Show => Value::Str(int(a, &v).to_string().into_bytes()),
                UnOp::Pad2 => Value::Str(pad2(int(a, &v))),
                UnOp::IsEmpty => Value::Bool(matches!(&v[a as usize], Value::Str(s) if s.is_empty())),
                UnOp::Len => Value::Int(match &v[a as usize] { Value::Ints(x) => x.len() as i64, Value::Strs(x) => x.len() as i64, _ => 0 }),
            },
            Node::Bin(op, a, b) => {
                let (x, y) = (int(a, &v) as i128, int(b, &v) as i128);
                match op {
                    BinOp::Add => Value::Int(clamp(x + y)),
                    BinOp::Sub => Value::Int(clamp(x - y)),
                    BinOp::Mul => Value::Int(clamp(x * y)),
                    BinOp::Div => Value::Int(if y == 0 { 0 } else { clamp(x / y) }),
                    BinOp::Rem => Value::Int(if y == 0 { 0 } else { clamp(x % y) }),
                    BinOp::Min => Value::Int(x.min(y) as i64),
                    BinOp::Max => Value::Int(x.max(y) as i64),
                    BinOp::Lt => Value::Bool(x < y),
                    BinOp::Le => Value::Bool(x <= y),
                    BinOp::Gt => Value::Bool(x > y),
                    BinOp::Ge => Value::Bool(x >= y),
                    BinOp::Eq => Value::Bool(v[a as usize] == v[b as usize]),
                    BinOp::Ne => Value::Bool(v[a as usize] != v[b as usize]),
                    BinOp::And => Value::Bool(boo(a, &v) && boo(b, &v)),
                    BinOp::Or => Value::Bool(boo(a, &v) || boo(b, &v)),
                    BinOp::Concat => match (&v[a as usize], &v[b as usize]) { (Value::Str(p), Value::Str(q)) => { let mut r = p.clone(); r.extend(q); Value::Str(r) } _ => Value::Str(vec![]) },
                    BinOp::Push => match (&v[a as usize], &v[b as usize]) {
                        (Value::Ints(l), Value::Int(e)) => { let mut r = l.clone(); r.push(*e); Value::Ints(r) }
                        (Value::Strs(l), Value::Str(e)) => { let mut r = l.clone(); r.push(e.clone()); Value::Strs(r) }
                        (o, _) => o.clone(),
                    },
                    BinOp::RemoveAt => match &v[a as usize] {
                        Value::Ints(l) => Value::Ints(l.iter().enumerate().filter(|(j, _)| *j as i128 != y).map(|(_, e)| *e).collect()),
                        Value::Strs(l) => Value::Strs(l.iter().enumerate().filter(|(j, _)| *j as i128 != y).map(|(_, e)| e.clone()).collect()),
                        o => o.clone(),
                    },
                    BinOp::Nth => match &v[a as usize] {
                        Value::Ints(l) => Value::Int(if y >= 0 && (y as usize) < l.len() { l[y as usize] } else { 0 }),
                        Value::Strs(l) => Value::Str(if y >= 0 && (y as usize) < l.len() { l[y as usize].clone() } else { vec![] }),
                        _ => Value::Int(0),
                    },
                }
            }
            Node::If(k, a, b) => if boo(k, &v) { v[a as usize].clone() } else { v[b as usize].clone() },
        };
        let _ = i;
        v.push(r);
    }
    v
}

pub fn step(c: &Checked, m: &Model, msg: &Message) -> Step {
    if msg.tag as usize >= c.arms.len() { return Step { model: m.clone(), effects: vec![] }; }
    let v = eval_all(c, m, &Ctx { msg: Some(msg), item: Value::Int(0), index: 0 });
    let arm = c.arms[msg.tag as usize];
    let mut values = m.values.clone();
    for s in &c.sets[arm.sets_start as usize..(arm.sets_start + arm.sets_count) as usize] {
        values[s.field as usize] = v[s.value as usize].clone();
    }
    let effects = c.effects[arm.effects_start as usize..(arm.effects_start + arm.effects_count) as usize].to_vec();
    Step { model: Model { values }, effects }
}

pub fn active_subs(c: &Checked, m: &Model) -> Vec<bool> {
    let v = eval_all(c, m, &Ctx { msg: None, item: Value::Int(0), index: 0 });
    c.subs.iter().map(|s| matches!(v[s.active as usize], Value::Bool(true))).collect()
}

fn attrs_of(c: &Checked, v: &[Value], start: u32, count: u32) -> Attrs {
    let mut a = Attrs::new();
    for spec in &c.attrs[start as usize..(start + count) as usize] {
        a = match *spec {
            AttrSpec::Static(n, s) => a.set(n, &c.strings[s as usize]),
            AttrSpec::Dyn(n, e) => match &v[e as usize] { Value::Str(s) => a.set(n, s), _ => a },
            AttrSpec::Flag(f, e) => a.flag(f, matches!(v[e as usize], Value::Bool(true))),
            AttrSpec::Url(u, h) => a.url(u, &c.hrefs[h as usize]),
            AttrSpec::Id(i) => a.set(AttrName::Id, c.ids[i as usize].as_bytes()),
            AttrSpec::On(_, _) => a,
        };
    }
    a
}

/// Renders tokens `from..to`; an `Each` renders its body per element (one level).
fn render_range(c: &Checked, m: &Model, v: &[Value], from: usize, to: usize, slots: &mut std::vec::IntoIter<Html>) -> Html {
    let mut stack: Vec<(Tag, u32, u32, Html)> = vec![];
    let mut out = Html::empty();
    let mut i = from;
    fn emit(stack: &mut Vec<(Tag, u32, u32, Html)>, out: &mut Html, h: Html) {
        match stack.last_mut() { Some(top) => top.3.push(h), None => out.push(h) }
    }
    while i < to {
        match c.tokens[i] {
            Token::Open(t, s, n) => stack.push((t, s, n, Html::empty())),
            Token::Close => { let (t, s, n, kids) = stack.pop().unwrap(); let h = Html::element(t, attrs_of(c, v, s, n), kids); emit(&mut stack, &mut out, h); }
            Token::Void(t, s, n) => { let h = Html::void_element(t, attrs_of(c, v, s, n)); emit(&mut stack, &mut out, h); }
            Token::Slot(t, s, n) => { let kids = slots.next().unwrap_or(Html::empty()); let h = Html::element(t, attrs_of(c, v, s, n), kids); emit(&mut stack, &mut out, h); }
            Token::Text(e) => { let h = match &v[e as usize] { Value::Str(s) => Html::text(s), _ => Html::empty() }; emit(&mut stack, &mut out, h); }
            Token::When(e) => {
                if !matches!(v[e as usize], Value::Bool(true)) {
                    let mut depth = 1; i += 1;
                    while depth > 0 { match c.tokens[i] { Token::When(_) => depth += 1, Token::EndWhen => depth -= 1, _ => {} } if depth > 0 { i += 1; } }
                }
            }
            Token::EndWhen => {}
            Token::Each(e, _) => {
                let mut end = i + 1;
                while !matches!(c.tokens[end], Token::EndEach) { end += 1; }
                let items: Vec<Value> = match &v[e as usize] {
                    Value::Ints(xs) => xs.iter().map(|x| Value::Int(*x)).collect(),
                    Value::Strs(xs) => xs.iter().map(|x| Value::Str(x.clone())).collect(),
                    _ => vec![],
                };
                for (k, item) in items.into_iter().enumerate() {
                    let vi = eval_all(c, m, &Ctx { msg: None, item, index: k as i64 });
                    let h = render_range(c, m, &vi, i + 1, end, slots);
                    emit(&mut stack, &mut out, h);
                }
                i = end;
            }
            Token::EndEach => {}
        }
        i += 1;
    }
    out
}

pub fn render(c: &Checked, m: &Model, slots: Vec<Html>) -> Html {
    let v = eval_all(c, m, &Ctx { msg: None, item: Value::Int(0), index: 0 });
    let mut it = slots.into_iter();
    render_range(c, m, &v, 0, c.tokens.len(), &mut it)
}

fn push_value_json(out: &mut Vec<u8>, v: &Value) {
    match v {
        Value::Int(n) => out.extend(n.to_string().bytes()),
        Value::Bool(b) => out.extend(if *b { b"true".as_slice() } else { b"false".as_slice() }),
        Value::Str(s) => push_json_string(out, s),
        Value::Ints(xs) => { out.push(b'['); for (k, x) in xs.iter().enumerate() { if k > 0 { out.push(b','); } out.extend(x.to_string().bytes()); } out.push(b']'); }
        Value::Strs(xs) => { out.push(b'['); for (k, x) in xs.iter().enumerate() { if k > 0 { out.push(b','); } push_json_string(out, x); } out.push(b']'); }
    }
}
pub fn model_json(c: &Checked, m: &Model) -> Vec<u8> {
    let mut out = vec![b'{'];
    for (k, (f, v)) in c.fields.iter().zip(m.values.iter()).enumerate() {
        if k > 0 { out.push(b','); }
        push_json_string(&mut out, f.name.as_bytes());
        out.push(b':');
        push_value_json(&mut out, v);
    }
    out.push(b'}');
    out
}
pub fn effect_json(c: &Checked, e: EffectSpec) -> Vec<u8> {
    let EffectSpec::Refresh { form, target, ok, fail } = e;
    let mut out = b"[\"refresh\",".to_vec();
    push_json_string(&mut out, c.ids[form as usize].as_bytes());
    out.push(b',');
    push_json_string(&mut out, c.ids[target as usize].as_bytes());
    out.extend(format!(",{},{}]", ok, fail).bytes());
    out
}

// ---------------------------------------------------------------------------
// §8 examples
// ---------------------------------------------------------------------------

pub mod examples {
    use super::*;
    fn n(s: &str) -> Name { Name::new(s.as_bytes()).unwrap() }

    pub fn counter() -> Checked {
        let mut b = Builder::new(n("counter"));
        let count = b.field_int(n("count"));
        let inc = b.msg(n("inc"));
        let dec = b.msg(n("dec"));
        let reset = b.msg(n("reset"));
        let t0 = b.get_int(count);
        let t1 = b.int(1);
        let t2 = b.add(t0, t1);
        let t3 = b.sub(t0, t1);
        let t4 = b.int(0);
        let t5 = b.show(t0);
        let t6 = b.eq_int(t0, t4);
        let minus = b.str(b"-");
        let plus = b.str(b"+");
        let reset_label = b.str(b"reset");
        let s_inc = b.set_int(count, t2);
        b.on(inc.tag(), vec![s_inc], vec![]);
        let s_dec = b.set_int(count, t3);
        b.on(dec.tag(), vec![s_dec], vec![]);
        let s_reset = b.set_int(count, t4);
        b.on(reset.tag(), vec![s_reset], vec![]);
        let a_root = b.attr(AttrName::Class, b"counter");
        let a_dec = b.on_click(dec);
        let a_span = b.attr(AttrName::Class, b"count");
        let a_inc = b.on_click(inc);
        let a_dis = b.flag(Flag::Disabled, t6);
        let a_reset = b.on_click(reset);
        let v_minus = b.text(minus);
        let v_dec = b.el(Tag::Button, vec![a_dec], vec![v_minus]);
        let v_count = b.text(t5);
        let v_span = b.el(Tag::SpanElement, vec![a_span], vec![v_count]);
        let v_plus = b.text(plus);
        let v_inc = b.el(Tag::Button, vec![a_inc], vec![v_plus]);
        let v_rl = b.text(reset_label);
        let v_reset = b.el(Tag::Button, vec![a_dis, a_reset], vec![v_rl]);
        let root = b.el(Tag::Div, vec![a_root], vec![v_dec, v_span, v_inc, v_reset]);
        b.finish(root).ok().unwrap()
    }

    pub fn stopwatch() -> Checked {
        let mut b = Builder::new(n("stopwatch"));
        let running = b.field_bool(n("running"));
        let started_at = b.field_int(n("started_at"));
        let banked = b.field_int(n("banked"));
        let now_f = b.field_int(n("now"));
        let skew = b.field_int(n("skew"));
        let mounted = b.msg(n("mounted"));
        let tick = b.msg(n("tick"));
        let start = b.msg(n("start"));
        let stop = b.msg(n("stop"));
        let reset = b.msg(n("reset"));
        let now = b.now();
        let g_skew = b.get_int(skew);
        let here = b.sub(now, g_skew);
        let g_now = b.get_int(now_f);
        let new_skew = b.sub(now, g_now);
        let g_running = b.get_bool(running);
        let g_started = b.get_int(started_at);
        let g_banked = b.get_int(banked);
        let zero = b.int(0);
        let tru = b.bool(true);
        let fals = b.bool(false);
        let run_here = b.sub(here, g_started);
        let run_here0 = b.max(zero, run_here);
        let banked2 = b.add(g_banked, run_here0);
        // derived view values
        let run_now = b.sub(g_now, g_started);
        let run_now0 = b.max(zero, run_now);
        let live = b.if_int(g_running, run_now0, zero);
        let elapsed = b.add(g_banked, live);
        let k1000 = b.int(1000);
        let k3600 = b.int(3600);
        let k60 = b.int(60);
        let secs = b.div(elapsed, k1000);
        let hours = b.div(secs, k3600);
        let mins_all = b.div(secs, k60);
        let mins = b.rem(mins_all, k60);
        let s = b.rem(secs, k60);
        let ph = b.pad2(hours);
        let pm = b.pad2(mins);
        let ps = b.pad2(s);
        let colon = b.str(b":");
        let c1 = b.concat(ph, colon);
        let c2 = b.concat(c1, pm);
        let c3 = b.concat(c2, colon);
        let clock = b.concat(c3, ps);
        let not_running = b.not(g_running);
        let elapsed_s = b.show(elapsed);
        let save = n("save");
        let entries = n("entries");
        let x = b.set_int(skew, new_skew);
        b.on(mounted.tag(), vec![x], vec![]);
        let x = b.set_int(now_f, here);
        b.on(tick.tag(), vec![x], vec![]);
        let (x, y, z) = (b.set_bool(running, tru), b.set_int(started_at, here), b.set_int(now_f, here));
        b.on(start.tag(), vec![x, y, z], vec![]);
        let (x, y, z) = (b.set_bool(running, fals), b.set_int(banked, banked2), b.set_int(now_f, here));
        let e = b.refresh(&save, &entries, None, None);
        b.on(stop.tag(), vec![x, y, z], vec![e]);
        let (x, y, z) = (b.set_int(banked, zero), b.set_int(started_at, here), b.set_int(now_f, here));
        b.on(reset.tag(), vec![x, y, z], vec![]);
        b.every(250, g_running, tick);
        b.on_mount(mounted);
        // view
        let a = vec![b.attr(AttrName::Class, b"elapsed"), b.attr(AttrName::Role, b"timer")];
        let t = b.text(clock);
        let v_clock = b.el(Tag::SpanElement, a, vec![t]);
        let a = vec![b.flag(Flag::Hidden, g_running), b.on_click(start)];
        let l = b.str(b"Start");
        let t = b.text(l);
        let v_start = b.el(Tag::Button, a, vec![t]);
        let a = vec![b.flag(Flag::Hidden, not_running), b.on_click(stop)];
        let l = b.str(b"Stop");
        let t = b.text(l);
        let v_stop = b.el(Tag::Button, a, vec![t]);
        let a = vec![b.flag(Flag::Disabled, g_running), b.on_click(reset)];
        let l = b.str(b"Reset");
        let t = b.text(l);
        let v_reset = b.el(Tag::Button, a, vec![t]);
        let action = Href::from_static(b"/timer/stop").unwrap();
        let a = vec![b.id(&save), b.attr(AttrName::Method, b"post"), b.url(UrlAttr::Action, &action)];
        let ia = vec![b.attr(AttrName::Type, b"hidden"), b.attr(AttrName::Name, b"elapsed_ms"), b.attr_dyn(AttrName::Value, elapsed_s)];
        let input = b.void(VoidTag::Input, ia);
        let v_form = b.el(Tag::Form, a, vec![input]);
        let a = vec![b.id(&entries), b.attr(AttrName::Class, b"entries")];
        let v_slot = b.slot(Tag::Ul, a);
        let a = vec![b.attr(AttrName::Class, b"stopwatch")];
        let root = b.el(Tag::Div, a, vec![v_clock, v_start, v_stop, v_reset, v_form, v_slot]);
        b.finish(root).ok().unwrap()
    }
}
