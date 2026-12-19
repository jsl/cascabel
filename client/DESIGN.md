# Cascabel client side: islands compiled to JavaScript

**Status: implemented and integrated (rustc proxy, Node, headless Chromium; no Rattle compiler yet).** The three crates exist in `client/expr`, `client/js` and `client/runtime`, and the example app in `../examples/stopwatch`. See the root `README.md` for what was run. This document was written first, as the contract between the three lanes; where the code differs, the change is noted inline as **Integration note** and the code wins. (Originally: design only, with the §6.2 primitives checked against BigInt on 15 million random cases and §6.1 run against a 20-line stub runtime under Node v24.24.0.)

App authors never write JavaScript. They build an **island** (a model, messages, an update and a view) as a *value* in Rattle by calling a builder. No macros. The same checked value is

1. evaluated on the server by a total evaluator for the first render, and
2. compiled by a Rattle function to JavaScript text that the browser runs,

with a drafted theorem that the two agree against an AnTT semantics of the JavaScript subset that the compiler emits.

Three crates are built in parallel by agents who cannot talk. This file is their only contract. Where it says **exactly**, do not deviate. If something here turns out to be impossible in Rattle, keep the names and the observable formats (§6, §7, §9) and note the deviation in your crate's `README.md`.

| Crate | Folder | Language | Depends on |
|---|---|---|---|
| `client_expr` | `client/expr/` | plain Rattle (`src/lib.rt`) + `specs/` + `proofs/` | `cascabel_core`, `std` |
| `client_js` | `client/js/` | plain Rattle + `specs/` + `proofs/`; test binary in the Rust dialect | `client_expr`, `cascabel_core`, `std` |
| `client_runtime` | `client/runtime/` | `runtime.js` (hand-written) + Rust dialect (`src/lib.rs`) | `cascabel`, `cascabel_core`, `client_expr`, `client_js`, `std` |

Each folder follows Cascabel's layout: `src/`, `specs/Lib.antt`, `proofs/`, `BUILD.bazel` (`rattle_library`, not yet run), a `README.md` with an honest Status section, and its own `check-with-rustc.sh` that takes `OUT=` (use `$CASCABEL_SCRATCH/<lane>/`), strips with the shared `../../proxy_strip.py` (read it: it drops whole lines that start with `ensures`, `requires`, `ghost `, `#[total]`; so keep every clause on **one line**, put each `ghost` field on its own line (the listings below compress them), write no `impl Model for`, and use only the derive spellings `#[derive(Drop)]`, `#[derive(Drop, Clone)]`, `#[derive(Clone, Copy)]`). Edit nothing outside your own folder. No git writes.

## 1. What we took from whom

Sources: Elm guide (architecture, ports, limits, keyed) and PureScript's documentation ("Differences from Haskell", FFI tips) were fetched for this document. The GHC numbers come from a Haskell Discourse thread. Ur/Web's site refused the connection, so its entry is from memory of the POPL 2015 paper. Elm's `1 // 0 == 0` and the size of its kernel are also from memory. Topcoat was read from `$CASCABEL_SCRATCH/ref/topcoat`.

| From | Taken | Left out, and why |
|---|---|---|
| **Elm** | The Elm Architecture: one model, messages, `update`, `view`; ticks as subscriptions; effects as data returned by `update`; a virtual DOM with keyed children (match by key, then move nodes); a tiny hand-written kernel and no way for app code to call JavaScript ("no surprise exceptions"; "entire categories of exploits just cannot happen"). Every operator is total: `x / 0 = 0`. | Higher-order functions, user types, the scheduler, ports. An island that needs raw JavaScript is out of scope. |
| **PureScript** | Strict evaluation, so "no need for a runtime system or overly complicated JavaScript output"; direct readable output; records are plain JS objects read as `m.field`; booleans, strings and arrays are native. | Currying, type classes, `Int` as 32-bit `\|0` (too small for millisecond timestamps), CoreFn as a separate IR: our checked island *is* the IR. |
| **GHCJS / GHC JS backend** | A warning. It carries the STG machine into JS: heap objects, thunks, its own threads and a heap scan for weak references. One reported Reflex app was 14.6 to 17.6 MiB of JS, 3.3 MiB after Closure's advanced mode. | Everything. Our budget is one runtime file under 300 lines, and each island compiles to a few kB. |
| **Ur/Web** | One language for both sides; the client part cannot build markup from strings; shared typed constants make the two ends agree (here: `Name` ids shared by a form, a slot and a refresh effect). `rpc` becomes the `Refresh` effect: POST, then swap server-rendered `Html`. | Fine-grained `source`/`signal` and `<dyn>`. See below. |
| **Topcoat** | The server evaluates the same expression for the first HTML; bind attributes (`:hidden`); a coherence suite that runs both sides and compares; "values sent back by the browser are user input". | `$(...)` needs a proc macro; `raw!` JavaScript; its known mismatches (`return` inside `if`, NaN captures) show why we keep the language first-order, total and integer-only. |

**One model, not signals.** A field read (`b.get_int(f)`) is our "signal read". We re-run `view` after each message and diff, as Elm does, instead of tracking which expression read which signal. The reason is the proof: agreement is then one statement about one pure function `step`, not a statement about a dependency graph.

## 2. Decisions

1. **Compiled code is an external file; the state is data.** `compile` emits one `/_cascabel/islands/NAME.js` per island, at server start. The page carries only the initial model as JSON in a hidden input's `value` (escaped by `Attrs`). Cascabel's CSP is already `script-src 'self'` with no inline script, and both options satisfy it. We did not choose "island as data, interpreted by the runtime" because the interpreter would be hand-written JavaScript that *is* the semantics: the trusted part grows and the Rattle compiler would have nothing to prove. With compiled output the trusted JavaScript is the primitives table and the DOM patcher, and the file is cacheable and readable.
2. **Flat arenas, no recursion.** Expressions are nodes in a `Vec`, each naming earlier nodes by index. Type checking, evaluation and compilation are each one forward loop. A view is a balanced token stream (`Open … Close`), rendered with an explicit stack that the checker bounds (`MAX_DEPTH`). No `Box`, no recursive `Drop`, no stack to overflow.
3. **`let` is a Rattle `let`.** A handle is `Copy`; using it twice shares the node. The compiler emits one `const tN` per node, so sharing is kept.
4. **Total and pure, so `if` may be eager.** Every operator has a result for every input, so evaluating both branches is unobservable. Both sides evaluate every node.
5. **`Int` is a safe integer.** Range ±(2^53 − 1) = ±9007199254740991. Arithmetic saturates at the ends. `/` truncates; `x / 0 = 0`, `x % 0 = 0`. No floats.
6. **Strings are opaque.** Concatenate, compare for equality, test for empty. No length, no ordering, no slicing: UTF-8 bytes and UTF-16 units disagree on all three.
7. **Typed handles plus a checker.** `EInt`, `EBool`, … have private fields, so Rattle's own type checker rejects `add(text, 1)`. `finish` re-checks everything on the stored form and returns `Checked`, the only input that `step`, `render` and `compile` accept.
8. **Time enters only through messages.** `update` may read `now` (milliseconds, the browser's `Date.now()`); `view` and subscriptions may not. Tests supply `now`.

## 3. Vocabulary

- **Island**: one interactive region. Name, fields, messages, arms, subscriptions, view.
- **Model**: one value per field. Travels to the browser as JSON. Untrusted when it comes back.
- **Message**: `(tag, arg, now)`. `tag` is the message's index in declaration order.
- **Arm**: what one message does: field assignments (all read the *old* model) and effects.
- **Slot**: an element in the view whose children belong to the server. The patcher never touches them; a `Refresh` effect replaces them.
- **Need**: bit set per node. `NEED_MSG = 1` (reads `now` or the argument), `NEED_ITEM_INT = 2`, `NEED_ITEM_STR = 4`, `NEED_INDEX = 8`. A node's need is the union of its operands' needs.

## 4. Crate `client_expr`

Crate root `#![targets("x86_64-linux")]`. Everything public is listed here. Signatures are exact; private fields are a suggestion.

**Integration note.** Views are built from `cascabel_core`'s `Tag`/`VoidTag`. The core lane had moved form elements into the typed `Node<InForm>` builders, so the islands of §8 had no `<button>`, `<form>` or `<input>`. The integration added `Tag::Button`, `Tag::Form` and `VoidTag::Input` back to the core. That loses none of the typed-nesting guarantees: `Node::<InForm>::flow` already accepted any `Html` inside a form and `into_flow` let inputs and buttons out of one. Table elements stay typed-only.

### 4.1 Stored form (public, `Copy`; `client_js` reads these)

```rattle
pub const MAX_INT: i64 = 9007199254740991;
pub const MAX_NODES: usize = 4096;     // also the cap on tokens, attrs, strings
pub const MAX_DEPTH: usize = 64;       // open elements + open When/Each
pub const MIN_INTERVAL_MS: u32 = 50;
pub const NEED_MSG: u8 = 1;  pub const NEED_ITEM_INT: u8 = 2;
pub const NEED_ITEM_STR: u8 = 4;  pub const NEED_INDEX: u8 = 8;

#[derive(Clone, Copy)] pub enum Ty { Int, Bool, Str, Ints, Strs }
#[derive(Clone, Copy)] pub enum Payload { None, Int, Str }

#[derive(Clone, Copy)] pub enum UnOp { Not, Neg, Show, Pad2, IsEmpty, Len }
#[derive(Clone, Copy)] pub enum BinOp {
    Add, Sub, Mul, Div, Rem, Min, Max,      // Int, Int -> Int
    Lt, Le, Gt, Ge,                         // Int, Int -> Bool
    Eq, Ne,                                 // T, T -> Bool for T in Int, Bool, Str
    And, Or,                                // Bool, Bool -> Bool
    Concat,                                 // Str, Str -> Str
    Push,                                   // Ints, Int -> Ints;  Strs, Str -> Strs
    RemoveAt,                               // list, Int -> list (index out of range: unchanged)
    Nth,                                    // list, Int -> element (out of range: 0 or "")
}
/// Operands are indices of earlier nodes. `Str(i)` indexes `strings()`, `Field(i)` indexes `fields()`.
#[derive(Clone, Copy)] pub enum Node {
    Int(i64), Bool(bool), Str(u32), EmptyInts, EmptyStrs,
    Field(u32),
    Now, ArgInt, ArgStr,                    // NEED_MSG. A missing or mistyped argument reads as 0 or ""
    ItemInt, ItemStr, Index,                // inside an Each body only
    Un(UnOp, u32), Bin(BinOp, u32, u32), If(u32, u32, u32),   // If: Bool, T, T -> T, any T
}
#[derive(Clone, Copy)] pub enum Event { Click, Input, Submit }
#[derive(Clone, Copy)] pub enum Key { Index, Item }
/// `start`, `count` index `attrs()`. Expression operands index `nodes()`.
#[derive(Clone, Copy)] pub enum Token {
    Open(Tag, u32, u32), Close,             // element with children
    Void(VoidTag, u32, u32),
    Slot(Tag, u32, u32),                    // element whose children the server owns; no Close
    Text(u32),                              // a Str node
    When(u32), EndWhen,                     // a Bool node
    Each(u32, Key), EndEach,                // an Ints or Strs node
}
#[derive(Clone, Copy)] pub enum AttrSpec {
    Static(AttrName, u32),                  // strings() index
    Dyn(AttrName, u32),                     // Str node
    Flag(Flag, u32),                        // Bool node
    Url(UrlAttr, u32),                      // hrefs() index
    Id(u32),                                // ids() index
    On(Event, u32),                         // message tag
}
#[derive(Clone, Copy)] pub struct SetSpec { pub field: u32, pub value: u32 }
/// POST the form with id `ids()[form]`, put the response into the slot `ids()[target]`,
/// then dispatch `ok` or `fail` (a message tag, or -1 for none).
#[derive(Clone, Copy)] pub enum EffectSpec { Refresh { form: u32, target: u32, ok: i32, fail: i32 } }
#[derive(Clone, Copy)] pub struct Arm { pub sets_start: u32, pub sets_count: u32, pub effects_start: u32, pub effects_count: u32 }
#[derive(Clone, Copy)] pub struct SubSpec { pub interval_ms: u32, pub active: u32, pub msg: u32 }
```

`Tag`, `VoidTag`, `AttrName`, `Flag`, `UrlAttr`, `Href`, `Html`, `Attrs` are `cascabel_core`'s.

### 4.2 Names, values, handles

```rattle
/// 1 to 32 bytes, first `a-z`, then `a-z 0-9 _`. Safe as a JS property name, an HTML id and a URL segment.
#[derive(Drop, Clone)] pub struct Name { bytes: Vec<u8>, ghost ok: { specs.name_ok bytes ≡ true } }
impl Name {
    #[total] pub fn new(text: &[u8]) -> Option<Name>
    pub fn as_bytes(&self) -> &[u8]
}
#[derive(Drop, Clone)] pub enum Value { Int(i64), Bool(bool), Str(Vec<u8>), Ints(Vec<i64>), Strs(Vec<Vec<u8>>) }
#[derive(Drop, Clone)] pub enum Arg { None, Int(i64), Str(Vec<u8>) }
#[derive(Drop, Clone)] pub struct Message { pub tag: u32, pub arg: Arg, pub now: i64 }
#[derive(Drop, Clone)] pub struct FieldDecl { pub name: Name, pub ty: Ty }
#[derive(Drop, Clone)] pub struct MsgDecl { pub name: Name, pub payload: Payload }

// Handles: `Copy`, one private `u32`. E* = expression (node index), F* = field, Msg* = message tag.
#[derive(Clone, Copy)] pub struct EInt { id: u32 }      // likewise EBool, EStr, EInts, EStrs
#[derive(Clone, Copy)] pub struct FInt { ix: u32 }      // likewise FBool, FStr, FInts, FStrs
#[derive(Clone, Copy)] pub struct Msg { tag: u32 }      // no argument
#[derive(Clone, Copy)] pub struct MsgInt { tag: u32 }   // Int argument
#[derive(Clone, Copy)] pub struct MsgStr { tag: u32 }   // Str argument
#[derive(Clone, Copy)] pub struct MsgTag { tag: u32 }   // any of the three: `m.tag()` on each
#[derive(Clone, Copy)] pub struct Set { spec: SetSpec }
#[derive(Clone, Copy)] pub struct Effect { spec: EffectSpec }
#[derive(Clone, Copy)] pub struct Attr { spec: AttrSpec }
/// A balanced run of tokens. Private, so every `View` is balanced by construction.
#[derive(Drop)] pub struct View { tokens: Vec<Token> }
```

A string `Value` must be valid UTF-8; nothing checks it (§10). An `Int` outside ±`MAX_INT` is clamped wherever it enters (`Checked::model`, `step`'s `now` and argument).

### 4.3 Builder

Every method is `#[total]`, takes `&mut self` and never fails: a bad or foreign handle is recorded and reported by `finish`. Past `MAX_NODES` the builder stops recording and `finish` returns `TooLarge`.

```rattle
#[derive(Drop)] pub struct Builder { /* name, fields, msgs, nodes, strings, hrefs, ids, attrs, arms, subs, mount, error */ }
impl Builder {
    pub fn new(name: Name) -> Builder
    // model and messages (declaration order = field index = message tag)
    pub fn field_int(&mut self, name: Name) -> FInt        // field_bool, field_str, field_ints, field_strs
    pub fn msg(&mut self, name: Name) -> Msg
    pub fn msg_int(&mut self, name: Name) -> MsgInt
    pub fn msg_str(&mut self, name: Name) -> MsgStr
    // leaves
    pub fn int(&mut self, n: i64) -> EInt
    pub fn bool(&mut self, b: bool) -> EBool
    pub fn str(&mut self, text: &[u8]) -> EStr
    pub fn empty_ints(&mut self) -> EInts                  // empty_strs
    pub fn get_int(&mut self, f: FInt) -> EInt             // get_bool, get_str, get_ints, get_strs
    pub fn now(&mut self) -> EInt
    pub fn arg_int(&mut self, m: MsgInt) -> EInt
    pub fn arg_str(&mut self, m: MsgStr) -> EStr
    pub fn item_int(&mut self) -> EInt                     // item_str
    pub fn index(&mut self) -> EInt
    // operators
    pub fn add(&mut self, a: EInt, b: EInt) -> EInt        // sub, mul, div, rem, min, max
    pub fn neg(&mut self, a: EInt) -> EInt
    pub fn lt(&mut self, a: EInt, b: EInt) -> EBool        // le, gt, ge, eq_int, ne_int
    pub fn eq_str(&mut self, a: EStr, b: EStr) -> EBool    // ne_str, eq_bool, ne_bool
    pub fn not(&mut self, a: EBool) -> EBool
    pub fn and(&mut self, a: EBool, b: EBool) -> EBool     // or
    pub fn if_int(&mut self, c: EBool, a: EInt, b: EInt) -> EInt   // if_bool, if_str, if_ints, if_strs
    pub fn show(&mut self, a: EInt) -> EStr                // decimal
    pub fn pad2(&mut self, a: EInt) -> EStr                // decimal, at least two digits
    pub fn concat(&mut self, a: EStr, b: EStr) -> EStr
    pub fn is_empty(&mut self, a: EStr) -> EBool
    pub fn len_ints(&mut self, a: EInts) -> EInt           // len_strs
    pub fn push_int(&mut self, a: EInts, x: EInt) -> EInts // push_str
    pub fn remove_int(&mut self, a: EInts, i: EInt) -> EInts   // remove_str
    pub fn nth_int(&mut self, a: EInts, i: EInt) -> EInt   // nth_str
    // update
    pub fn set_int(&mut self, f: FInt, v: EInt) -> Set     // set_bool, set_str, set_ints, set_strs
    pub fn refresh(&mut self, form: &Name, target: &Name, ok: Option<MsgTag>, fail: Option<MsgTag>) -> Effect
    pub fn on(&mut self, msg: MsgTag, sets: Vec<Set>, effects: Vec<Effect>)   // at most once per message
    pub fn every(&mut self, interval_ms: u32, active: EBool, msg: Msg)        // tick while `active`
    pub fn on_mount(&mut self, msg: Msg)                   // dispatched once after mounting
    // view
    pub fn attr(&mut self, name: AttrName, value: &[u8]) -> Attr
    pub fn attr_dyn(&mut self, name: AttrName, value: EStr) -> Attr
    pub fn flag(&mut self, flag: Flag, on: EBool) -> Attr
    pub fn url(&mut self, name: UrlAttr, href: &Href) -> Attr
    pub fn id(&mut self, id: &Name) -> Attr
    pub fn on_click(&mut self, msg: Msg) -> Attr
    pub fn on_submit(&mut self, msg: Msg) -> Attr          // the runtime calls preventDefault
    pub fn on_input(&mut self, msg: MsgStr) -> Attr        // argument = the element's value
    pub fn el(&mut self, tag: Tag, attrs: Vec<Attr>, children: Vec<View>) -> View
    pub fn void(&mut self, tag: VoidTag, attrs: Vec<Attr>) -> View
    pub fn slot(&mut self, tag: Tag, attrs: Vec<Attr>) -> View   // needs an `id` attr
    pub fn text(&mut self, value: EStr) -> View
    pub fn when(&mut self, cond: EBool, children: Vec<View>) -> View
    pub fn each_int(&mut self, list: EInts, key: Key, body: View) -> View   // each_str
    // done
    pub fn finish(self, view: View) -> Result<Checked, CheckError>
}
impl Msg { pub fn tag(self) -> MsgTag }    // also on MsgInt, MsgStr
```

Form input binding is `attr_dyn(AttrName::Value, b.get_str(f))` plus `on_input(m)` with the arm `on(m.tag(), vec![b.set_str(f, b.arg_str(m))], vec![])`. A message with no `on` leaves the model unchanged. A field with no `Set` in an arm keeps its value.

### 4.4 The checker

```rattle
#[derive(Clone, Copy)] pub enum CheckError {
    TooLarge, BadHandle, IntOutOfRange, DuplicateName, DuplicateArm, DuplicateId, IllTyped,
    NeedNotMet,          // `now`/arg outside an arm, or an item outside (or in the wrong kind of) Each
    BadView,             // unbalanced, too deep, root not one element, nested Each, Each body not one element,
                         // Slot inside When/Each or without an id, `AttrName::Id` used instead of `id()`
    BadEvent,            // unknown tag, or the message's payload does not fit the event
    BadInterval,         // below MIN_INTERVAL_MS
    BadEffect,           // form id not on a `Tag::Form` in this view, or target id not on a Slot
}
#[derive(Drop)] pub struct Checked { /* the builder's tables + types + needs */ ghost ok: { specs.well_formed … } }
impl Checked {
    pub fn name(&self) -> &Name
    pub fn fields(&self) -> &[FieldDecl]
    pub fn msgs(&self) -> &[MsgDecl]
    pub fn nodes(&self) -> &[Node]
    pub fn types(&self) -> &[Ty]           // types()[i] is node i's type
    pub fn needs(&self) -> &[u8]           // needs()[i] is node i's need
    pub fn strings(&self) -> &[Vec<u8>]
    pub fn hrefs(&self) -> &[Href]
    pub fn ids(&self) -> &[Name]
    pub fn arms(&self) -> &[Arm]           // exactly one per message, in tag order (empty if no `on`)
    pub fn sets(&self) -> &[SetSpec]
    pub fn effects(&self) -> &[EffectSpec]
    pub fn subs(&self) -> &[SubSpec]
    pub fn mount(&self) -> i32             // message tag or -1
    pub fn tokens(&self) -> &[Token]
    pub fn attrs(&self) -> &[AttrSpec]
    #[total] pub fn model(&self, values: Vec<Value>) -> Option<Model>   // one value per field, of its type
}
#[derive(Drop, Clone)] pub struct Model { values: Vec<Value> }
impl Model { pub fn values(&self) -> &[Value] }
```

`well_formed` (drafted in `specs/Lib.antt`) is what `finish` establishes and what the other crates may assume: every index is in range; every operand index is below its node's index; `types` and `needs` are as §4.1 and §3 define; a `Set`'s value has its field's type; values used by arms need at most `NEED_MSG`; values used by subscriptions and by the view outside an `Each` need nothing; values used inside `each_int` need at most `NEED_ITEM_INT | NEED_INDEX` (`each_str`: `NEED_ITEM_STR | NEED_INDEX`); the tokens are balanced within `MAX_DEPTH`; the whole view is one `Open … Close` element; the other `BadView`/`BadEvent`/`BadEffect` rules hold. `On(Click | Submit, tag)` needs `Payload::None`; `On(Input, tag)` needs `Payload::Str`.

### 4.5 The evaluator

```rattle
#[derive(Drop)] pub struct Step { pub model: Model, pub effects: Vec<EffectSpec> }

#[total] pub fn step(c: &Checked, m: &Model, msg: &Message) -> Step
    ensures { result ≡ specs.step c.now m.now msg.now }
#[total] pub fn render(c: &Checked, m: &Model, slots: Vec<Html>) -> Html
    ensures { html_bytes result ≡ specs.render c.now m.now (slot_bytes slots) }
#[total] pub fn active_subs(c: &Checked, m: &Model) -> Vec<bool>
#[total] pub fn model_json(c: &Checked, m: &Model) -> Vec<u8>
#[total] pub fn effect_json(c: &Checked, e: EffectSpec) -> Vec<u8>
pub mod examples { pub fn counter() -> Checked;  pub fn stopwatch() -> Checked;
                   pub fn stopwatch_at(action: &Href) -> Checked }   // §8, Rust-dialect file is fine
// Integration note: `stopwatch_at` takes the `save` form's action, so an app passes the
// link from its own typed route; `stopwatch()` is `stopwatch_at("/timer/stop")`.
```

- `step`: an unknown `tag` returns the model unchanged with no effects. Otherwise evaluate every node forward (`Now` = clamped `msg.now`; `ArgInt` = the argument if it is an `Int`, else 0; `ArgStr` likewise, else empty; item nodes read 0, empty, 0), then build the new model from the arm's sets (the last `Set` of a field wins) and return the arm's effects in order.
- `render` builds the result **only through `Html`/`Attrs` constructors**, so the output is markup by `cascabel_core`'s invariant and every dynamic string is escaped there. Rules: `Text(e)` is `Html::text`; attributes appear in declaration order; `Static`/`Dyn` use `Attrs::set`, `Flag` uses `Attrs::flag`, `Url` uses `Attrs::url`, `Id(i)` is `set(AttrName::Id, ids[i])`, `On` renders nothing; `When(c)` with a false `c` renders nothing up to its `EndWhen`; `Each` renders its body once per element with the item and index set; the k-th `Slot` in token order gets `slots[k]` as its children (or nothing if the vector is shorter).
- `model_json`: `{"field":value,…}` in field order, no spaces; ints as decimal; strings through `cascabel_core::push_json_string`; lists as arrays.
- `effect_json`: `["refresh","FORM_ID","TARGET_ID",OK,FAIL]`.

`specs/Lib.antt` holds the twins (`eval_node`, `step`, `render`, `name_ok`, `clamp`, `well_formed`), written by structural recursion over the node list, as `rattle/examples/exprc` does with `specs/Twins.antt`. Operator meanings are the table in §6.2, over `ℤ`, `Bool`, `List ℕ` and lists of those.

## 5. Crate `client_js`

```rattle
/// JavaScript source text. The field is private and this crate builds it only through the
/// constructors below, so a string from the island can reach the output only inside a literal.
#[derive(Drop)] pub struct Js { bytes: Vec<u8>, ghost printed: { specs.Printed bytes } }
impl Js {
    pub fn as_bytes(&self) -> &[u8]
    pub fn into_bytes(self) -> Vec<u8>
}
#[total] pub fn push_js_string(out: &mut Vec<u8>, text: &[u8])
    ensures { out.new ≡ out.old ++ (34 ∷ specs.js_escape text.now ++ (34 ∷ [])) }
#[total] pub fn compile(c: &Checked) -> Js
    ensures { specs.Agrees c.now result }
```

Inside the crate, `Js` gets a small set of `pub(crate)` constructors, each `#[total]`, for example `Js::int(i64)`, `Js::bool(bool)`, `Js::string(&[u8])`, `Js::temp(u32)` (`tN`), `Js::member(&Name)` (`m.NAME`), `Js::keyword(Keyword)` for the fixed words, `Js::prim(Prim, Vec<Js>)`, `Js::infix(Infix, Js, Js)` (always parenthesised), `Js::cond`, `Js::array(Vec<Js>)`, `Js::object(Vec<(Vec<u8>, Js)>)` with fixed keys, `Js::append`. There is **no** constructor from raw bytes. Names of tags, attributes and flags go through `Js::string` as well.

`js_escape` (exactly): `"` → `\"`, `\` → `\\`, bytes below 0x20 and 0x7F → `\u00XX` (upper-case hex), `<` → `\u003C`, `>` → `\u003E`, `&` → `\u0026`; every other byte, including bytes ≥ 0x80, unchanged. Lemma to state (`proofs/Safety.antt`): the output has no `"` that is not preceded by an odd run of `\`, no line break, and none of `< > &`, so a literal cannot end early whatever the input, valid UTF-8 or not.

The compiler is forward loops over `nodes()` and `tokens()`; no recursion. Rules:

- Each function declares, in index order, `const tI = RHS;` for every node that its roots reach (one backward marking loop: operands have smaller indices). Roots: `update`, the values of all sets; `subs`, the `active` nodes; `view`, the nodes named by tokens and attributes. An `Each` callback declares only the reached nodes whose need has an item or index bit; the others are already in scope. If you cut the marking pass, declare every node whose need the function provides (`update`: `NEED_MSG`; the others: nothing). The extra lines are harmless.
- RHS per node: see §6.2. Operands are always `tJ`.
- Tokens map one to one onto the vnode literal of §6.3.

### 5.1 The AnTT side (drafted; check syntax with `$RATTLE_CHECKOUT/build/cargo/release/antt` if it accepts the file standalone)

`specs/Js.antt` defines, as plain data and structural functions:

- `JVal`: `num ℤ | bool Bool | str (List ℕ) | arr (List JVal) | obj (List (List ℕ × JVal)) | null`.
- `JExpr`: literals, `temp ℕ`, `field name`, `arg`, `now`, `item`, `index`, `prim Prim (List JExpr)`, `infix op e e`, `not e`, `cond e e e`, `array`, `object`, `map e body`, `typeof_is tag e`.
- `JFun`: a list of `const` bindings and a returned `JExpr` (for `update`: one per `case`).
- `js_eval : JEnv → JExpr → JVal`, total, with each `Prim` given by the right column of §6.2 over `ℤ` (not over doubles), `===` as equality of same-typed scalars, `+` on two `str` as `++`.
- `print : JProg → List ℕ`, the exact text of §6.1, and `Printed bytes = (p : JProg) × (bytes ≡ print p)`.
- `embed : Value → JVal` and `lower : Checked → JProg`.

Theorems to state in `proofs/Agreement.antt` (prove what time allows, leave the rest as named holes):

```antt
agree_node  : well_formed c → (i < length c.nodes) → js_eval (jenv c env) (temp i) ≡ embed (eval_node c env i)
agree_step  : well_formed c → js_update (lower c) (embed_model m) tag (embed_arg a) now ≡ embed_step (step c m msg)
agree_view  : well_formed c → vnode_html (js_view (lower c) (embed_model m)) ≡ render c m []
agree_subs  : well_formed c → js_subs (lower c) (embed_model m) ≡ embed_subs (active_subs c m)
Agrees c js : js.bytes ≡ print (lower c)        -- what `compile` ensures; with the four above it is the theorem
```

`vnode_html` is the spec twin of the runtime's `html` function (§7.1).

**Trusted, not proved** (say so in the README): that a real engine runs `print p` as `js_eval p` (our semantics is faithful to ECMAScript for this subset); that the primitives in `runtime.js` compute the §6.2 integer functions on IEEE doubles; that UTF-8 strings and JS strings correspond (valid UTF-8 only); `runtime.js` itself (patcher, events, timers, fetch); `JSON.parse` of `model_json`. The differential test (§9) is the evidence for these.

## 6. The emitted file (contract between `client_js` and `client_runtime`)

### 6.1 Shape (exactly; whitespace is free)

```js
"use strict";
(function (C) {
  const P = C.prim;
  C.define("counter", {
    fields: ["count"],
    mount: -1,
    update: function (m, tag, p, now) {
      const t0 = m.count;
      const t1 = 1;
      const t2 = P.add(t0, t1);
      const t3 = P.sub(t0, t1);
      const t4 = 0;
      switch (tag) {
        case 0: return [{count: t2}, []];
        case 1: return [{count: t3}, []];
        case 2: return [{count: t4}, []];
        default: return [m, []];
      }
    },
    view: function (m) {
      const t0 = m.count;
      const t4 = 0;
      const t5 = P.show(t0);
      const t6 = (t0 === t4);
      return {t: "div", a: [["a", "class", "counter"]], c: [
        {t: "button", a: [["on", "click", 1, 0]], c: ["-"]},
        {t: "span", a: [["a", "class", "count"]], c: [t5]},
        {t: "button", a: [["on", "click", 0, 0]], c: ["+"]},
        {t: "button", a: [["f", "disabled", t6], ["on", "click", 2, 0]], c: ["reset"]}
      ]};
    },
    subs: function (m) { return []; }
  });
})(Cascabel);
```

- The wrapper function is required: two island files on one page must not both declare a global `const`.
- `update` returns `[newModel, effects]`. The new model is a fresh object with **every** field, in field order; unset fields are `m.NAME`. Effects are the arrays of `effect_json`.
- `subs` returns `[[interval_ms, active, tag], …]` in declaration order.
- `ArgInt` is `(typeof p === "number" ? p : 0)`; `ArgStr` is `(typeof p === "string" ? p : "")`; `Now` is `now`; `ItemInt`/`ItemStr` is `item`; `Index` is `index`; `Field(i)` is `m.NAME`.
- A text child that is a string literal node may be inlined as the literal (as above) or referenced as `tN`.

### 6.2 Operators (exactly)

`MAX` = 9007199254740991. `clamp(x) = Math.min(MAX, Math.max(-MAX, x)) + 0`. The `+ 0` turns `-0` into `0`; without it `-5 * 0`, `Math.trunc(-1 / 2)` and `-1 % 1` give `-0`.

| Node | Emitted JavaScript | Meaning on the server (and in `js_eval`) |
|---|---|---|
| `Add` `Sub` `Mul` | `P.add(a, b)` `P.sub(a, b)` `P.mul(a, b)` = `clamp(a + b)` … | clamp to ±MAX of the exact result |
| `Div` | `P.div(a, b)` = `b === 0 ? 0 : Math.trunc(a / b) + 0` | truncating; 0 if `b` is 0 |
| `Rem` | `P.rem(a, b)` = `b === 0 ? 0 : (a % b) + 0` | sign of `a`; 0 if `b` is 0 |
| `Neg` | `P.neg(a)` = `0 - a` | negation |
| `Min` `Max` | `P.min(a, b)` `P.max(a, b)` = `Math.min` / `Math.max` | |
| `Lt` `Le` `Gt` `Ge` | `(a < b)` `(a <= b)` `(a > b)` `(a >= b)` | on integers |
| `Eq` `Ne` | `(a === b)` `(a !== b)` | same-typed Int, Bool or Str |
| `Not` `And` `Or` | `(!a)` `(a && b)` `(a \|\| b)` | operands are booleans, so is the result |
| `If` | `(c ? a : b)` | |
| `Concat` | `(a + b)` | both are strings |
| `IsEmpty` | `(a === "")` | |
| `Show` | `P.show(a)` = `String(a)` | decimal, `-` for negatives, no exponent in this range |
| `Pad2` | `P.pad2(a)` = `a < 0 ? "-" + P.pad2(0 - a) : a < 10 ? "0" + a : String(a)` | at least two digits |
| `Len` | `P.len(a)` = `a.length` | |
| `Push` | `P.push(a, x)` = `a.concat([x])` | append; never mutates |
| `RemoveAt` | `P.removeAt(a, i)` = `a.filter(function (_, j) { return j !== i; })` | unchanged if out of range |
| `Nth` | `P.nth(a, i, d)` = `i >= 0 && i < a.length ? a[i] : d` | `d` is `0` or `""`, emitted by the compiler |
| `EmptyInts` `EmptyStrs` | `[]` | |

On the server, `Mul` must not overflow `i64` before clamping (operands reach 2^53): widen, or compare against `MAX_INT / |b|` first.

### 6.3 Virtual nodes (exactly)

```
Elem  = { t: string, a: [Attr…], c: [Child…] }        Void: c is []
Slot  = { t: string, a: [Attr…], c: [], s: 1 }
Attr  = ["a", name, string]          Static, Dyn, Url (the href's text), Id (name "id")
      | ["f", name, boolean]         Flag
      | ["on", event, tag, mode]     event: "click" | "input" | "submit"; mode 1 = send the value, else 0
Child = string                       Text
      | Elem | Slot
      | Child[] | null               When: (cond ? [children…] : null)
      | { k: key, n: Elem }[]        Each: list.map(function (item, index) { …consts…; return {k: K, n: ELEM}; })
```

`K` is `index` for `Key::Index` and `item` for `Key::Item`. The runtime flattens `Child[]` and drops `null` before it renders or patches. Attributes keep declaration order.

## 7. Crate `client_runtime`

### 7.1 `runtime.js`

One file, `"use strict"`, no dependencies, no `eval`, no `new Function`, no inline handlers, no `innerHTML` with anything but a server response for a slot. Target under 300 lines. It must load in Node without a DOM (guard every DOM use with `typeof document !== "undefined"`), and end with `if (typeof module === "object") module.exports = Cascabel;`.

```
Cascabel.prim                          the table of §6.2: add sub mul div rem neg min max show pad2 len push removeAt nth
Cascabel.define(name, def)             register; def = {fields, mount, update, view, subs}
Cascabel.step(name, model, tag, arg, now) -> [model, effects]     pure
Cascabel.html(name, model) -> string                              pure: view, flatten, serialise
Cascabel.subs(name, model) -> [[ms, active, tag], …]              pure
Cascabel.mountAll(root)                DOM: mount every island under root (called once on DOMContentLoaded)
```

`Cascabel.html` must produce byte for byte what `client_expr::render` produces (with empty slots): `<tag` then attributes then `>`, children, `</tag>`; void elements (`br hr img input meta link`) have no end tag; `["a", n, v]` is ` n="v"` with `& < > " '` as `&amp; &lt; &gt; &quot; &#39;`; `["f", n, true]` is ` n`, `false` is nothing; `["on", …]` is nothing; text escapes `& < >` only.

Mounting. The server emits, for each island (§7.2):

```html
<div class="cascabel-island">
  <input type="hidden" name="cascabel-island" value="stopwatch" autocomplete="off">
  <input type="hidden" name="cascabel-model" value="{…model_json, attribute-escaped…}" autocomplete="off">
  <div class="stopwatch">…the view's root element, rendered by the server…</div>
</div>
```

For each `.cascabel-island`: read the name and `JSON.parse` the model from the two inputs, compute `view(model)`, and **adopt** the existing root element: walk the vnode and the DOM together; keep a DOM node when its tag matches, fix its attributes, and rebuild only a subtree whose shape differs. Never touch a slot's children. Then attach three delegated listeners on the root element (`click`, `input`, `submit`): walk from `event.target` up to the root, and at the first element whose vnode has a handler for the event, dispatch it (`submit`: `preventDefault()`; `mode` 1: argument is `target.value`). Then sync subscriptions, and dispatch `def.mount` if it is not -1.

`dispatch(tag, arg)`: `now = Date.now()`; `[model, effects] = def.update(model, tag, arg, now)`; patch the DOM from the old vnode to `def.view(model)`; sync subscriptions (one `setInterval` per subscription index: start it when `active` turns true, clear it when false); run effects.

Patching children: flatten first. Keyed children (`{k, n}`) match an old child with the same key and tag; unkeyed children match the next unused unkeyed old child with the same kind (text or same tag). A match is patched in place and moved with `insertBefore` if needed; otherwise a node is created; unused old nodes are removed. Adjacent strings are separate text nodes after a patch but one node after the server's render: when adopting, merge adjacent strings and drop empty ones on the vnode side first, or rebuild that child list. Attributes: `["a", "value", v]` sets the **property** `value` (only when it differs, to keep the caret); `["f", "checked" | "selected", b]` sets the property too; other flags use `toggleAttribute`.

`["refresh", formId, targetId, ok, fail]`: find both by `document.getElementById`. Send `fetch(form.action, {method: "POST", credentials: "same-origin", headers: {"Content-Type": "application/x-www-form-urlencoded", "X-Cascabel-Fragment": "1"}, body: new URLSearchParams(new FormData(form)).toString()})`. On a 2xx response whose type is `text/html`, set the target's children from the body, call `mountAll(target)`, and dispatch `ok` if it is not -1. On anything else dispatch `fail` if it is not -1. The response is `Html` built by a Cascabel handler, so it has no script and no handler attribute, and the CSP blocks both anyway. The router's same-origin check applies to this POST like any other.

### 7.2 Typed builders (Rust dialect, `src/lib.rs`)

```rust
/// Compiled islands plus the runtime file. Build it once at start-up and keep it in the app state.
pub struct Islands { /* Vec<(Name, Js)> */ }
impl Islands {
    pub fn new() -> Islands;
    pub fn add(&mut self, island: &Checked);                    // calls client_js::compile; panics on a duplicate name
    /// GET handler body. `file` is `runtime.js` or `islands/NAME.js`; anything else is 404.
    pub fn respond(&self, file: &str) -> Result<Response, Error>;
}
pub trait HasIslands { fn islands(&self) -> &Islands; }
/// Adds `GET /_cascabel/runtime.js` and `GET /_cascabel/islands/{file}`.
pub fn routes<S: HasIslands>(builder: RouterBuilder<S>) -> RouterBuilder<S>;

pub fn runtime_href() -> Href;                                  // /_cascabel/runtime.js
pub fn island_href(name: &Name) -> Href;                        // /_cascabel/islands/NAME.js
/// `<script src=… defer></script>` for the runtime, then one per island, in this order. Put it in `<head>`.
pub fn scripts(islands: &[&Checked]) -> Html;
/// The placeholder of §7.1: wrapper, two hidden inputs, and `client_expr::render(island, model, slots)`.
pub fn embed(island: &Checked, model: &Model, slots: Vec<Html>) -> Html;
/// True if the request came from a `Refresh` effect (`X-Cascabel-Fragment: 1`).
pub fn is_fragment_request(cx: &Cx) -> bool;
```

- `respond` returns status 200 with `Content-Type: text/javascript; charset=utf-8` and `Cache-Control: no-cache`; Cascabel adds `X-Content-Type-Options: nosniff` to every response. Only `Js` values and the embedded runtime are ever served from these routes.
- `runtime.js` is embedded with `include_str!("../runtime.js")` (the dialect has `include_str!` with a literal path; there is no `include_bytes!`).
- If a generic `fn` does not coerce to the router's `fn` pointer in Rattle, drop `routes` and let the app write a two-line handler that calls `respond`.
- **Script tag (done).** `Tag` has no `script` on purpose. The one script constructor is `Html::script_src(src: &Href) -> Html` in `cascabel_core` (this section first called it `Html::external_script`): `<script src="HREF" defer></script>` with an empty body. An `Href` is same-origin by its invariant, so the CSP and the type say the same thing. `client_runtime` uses it; no `dangerous_raw_html` remains.
- **Typed routes (integration).** `routes` registers `runtime_route() -> Route0` (`/_cascabel/runtime.js`) and `island_route() -> Route1<IslandFile>` (`/_cascabel/islands/{file}`), where `IslandFile` is a `PathParam` that reads back only `NAME.js` for a valid `Name`. `runtime_href` and `island_href` are built from the same route values, so a script tag can't point at a path the server doesn't serve. `respond(&str)` is unchanged.
- Do not put an island inside a `<form>`: its two hidden inputs would be submitted.

Also (moved by the integration to the repo's `examples/stopwatch/src/main.rs`, with typed routes and a stylesheet served by `Response::static_bytes`):, a page with both example islands, a `POST /timer/stop` handler that returns a fragment, and `--self-check` in the style of `examples/hello` (routes answer, headers are right, the page contains the placeholder).

## 8. Worked example (used by all three crates)

**Counter** (`counter`). Field `count: Int`. Messages `inc` (0), `dec` (1), `reset` (2). `inc`: `count = add(count, 1)`. `dec`: `count = sub(count, 1)`. `reset`: `count = 0`. Nodes in this order: `t0 = get count`, `t1 = 1`, `t2 = add`, `t3 = sub`, `t4 = 0`, `t5 = show(t0)`, `t6 = eq_int(t0, t4)`, then the three text literals. View, and the server's render for `count = 0`:

```html
<div class="counter"><button>-</button><span class="count">0</span><button>+</button><button disabled>reset</button></div>
```

§6.1 is its compiled form (text literals inlined).

**Stopwatch** (`stopwatch`). Times are milliseconds. The server and the browser have different clocks, so the model keeps server time and a measured `skew`.

| Field | Type | Meaning |
|---|---|---|
| `running` | Bool | a run is in progress |
| `started_at` | Int | server time when the current run began |
| `banked` | Int | time from finished runs |
| `now` | Int | server time, as last known (the server sets it when it renders) |
| `skew` | Int | browser clock minus server clock; 0 until mounted |

Messages: `mounted` (0), `tick` (1), `start` (2), `stop` (3), `reset` (4). Let `here = sub(now(), get skew)` (the browser's time on the server's clock).

| Message | Sets | Effects |
|---|---|---|
| `mounted` (via `on_mount`) | `skew = sub(now(), get now)` | |
| `tick` | `now = here` | |
| `start` | `running = true`, `started_at = here`, `now = here` | |
| `stop` | `running = false`, `banked = add(banked, max(0, sub(here, started_at)))`, `now = here` | `refresh(save, entries, None, None)` |
| `reset` | `banked = 0`, `started_at = here`, `now = here` | |

Derived: `elapsed = add(banked, if_int(running, max(0, sub(get now, started_at)), 0))`, `secs = div(elapsed, 1000)`, `clock = pad2(div(secs, 3600)) ++ ":" ++ pad2(rem(div(secs, 60), 60)) ++ ":" ++ pad2(rem(secs, 60))`. Subscription: `every(250, get running, tick)`. Ids: `save`, `entries`. View:

```html
<div class="stopwatch">
  <span class="elapsed" role="timer">{clock}</span>
  <button hidden={running} on:click=start>Start</button>
  <button hidden={not running} on:click=stop>Stop</button>
  <button disabled={running} on:click=reset>Reset</button>
  <form id="save" method="post" action="/timer/stop"><input type="hidden" name="elapsed_ms" value={show(elapsed)}></form>
  <ul id="entries" class="entries">…slot…</ul>
</div>
```

The display is computed from `started_at`, so a late or dropped tick cannot make it drift. With the model `{false, 0, 0, 0, 0}` the clock reads `00:00:00`; after `start` at `now = 1000`, `tick` at `now = 3723500`, the clock reads `01:02:02`.

Stretch (cut first): a `laps: Ints` field, a `lap` message that pushes `elapsed`, and `each_int(laps, Key::Index, <li>{show(item)}</li>)`.

## 9. Differential test convention

Same island, same message sequence: the server's result must equal the emitted JavaScript's.

1. `client_js` owns `tests/gen_traces.rs` (Rust dialect binary). `gen_traces OUTDIR` writes, for `counter` and `stopwatch`, `NAME.js` (`compile`) and `NAME.trace.json`:
   ```json
   {"island":"counter","steps":[
     {"msg":null,"model":{"count":0},"html":"<div class=\"counter\">…</div>","subs":[],"effects":[]},
     {"msg":{"tag":0,"arg":null,"now":1000},"model":{"count":1},"html":"…","subs":[],"effects":[]}]}
   ```
   Step 0 is the initial model. Each later step applies `msg` to the previous model with `client_expr::step`. `model` is `model_json`, `html` is `render` with no slots as a JSON string, `subs` is `active_subs`, `effects` is a list of `effect_json`. `arg` is `null`, a number or a string. Include at least: every message of both islands, an unknown tag, saturation (`count` at `MAX_INT`, then `inc`), a negative `now`, and a string with `<`, `"`, `&` and a non-ASCII character if any island has a string field.
2. `client_runtime` owns `test/diff.js`: `node test/diff.js runtime.js NAME.js NAME.trace.json`. It sets `globalThis.Cascabel = require(runtime)`, loads the island file, and for each step checks, after `JSON.parse` of the expected side: the model (deep equality), `Cascabel.html` (string equality), the `active` column of `Cascabel.subs`, and the effects. It prints `ok NAME: N steps` or the first mismatch and exits 1.
3. Node is `node` (v24.24.0, present). Stretch: a page under `test/` that loads both scripts and a replay script as external files, run with `~/.cache/ms-playwright/chromium_headless_shell-1234/*/chrome-headless-shell --dump-dom --virtual-time-budget=5000 file://…`, checking the DOM after real `click` events.
4. Until the other crate exists: `client_runtime` hand-writes `test/fixtures/counter.js` (§6.1 verbatim) and a matching trace; `client_js` runs its output for `counter` under Node against a twenty-line stub of `Cascabel.prim`/`define` and compares with §6.1 and §8 by behaviour, not by text. Say in the README which of these actually ran.

Everything compiled before a Rattle compiler exists is a **rustc proxy** build. Say so.

## 10. Non-goals and known gaps

- No JavaScript escape hatch, no ports, no `raw!`. No floats. No user-defined types, functions, recursion or loops in the expression language. No records beyond the model.
- No nested `Each`; no `Each` over records; no string length, ordering or parsing.
- One instance per page of an island that uses ids. No routing, no history, no WebSockets, no optimistic updates, no animation, no `requestAnimationFrame` batching.
- No progressive enhancement: before the scripts load, buttons do nothing.
- Strings must be valid UTF-8 on the server and well-formed UTF-16 in the browser; a lone surrogate typed into an input breaks agreement. Not checked.
- The model in the page is readable and editable by the user. Never put a secret in it, and treat anything a `Refresh` posts as untrusted input, as with any form.
- If adoption fails for an element that contains a slot, the slot's content is lost (log it).
- No cache busting: scripts are served `no-cache`.
- The proofs are drafted. The trusted base is listed in §5.1.

## 11. Order of work and what to cut

| Crate | Order | Cut first |
|---|---|---|
| `client_expr` | §4.1 types → builder → `finish` checks → node evaluator → `step` → `render` → JSON → examples → specs → proofs | lists and `Each`; `BadEffect` id checks; proofs beyond totality of the node evaluator |
| `client_js` | `push_js_string` + `Js` → node RHS → `update` → `view` tokens → `subs` → `gen_traces` → `specs/Js.antt` → theorem statements | `Each`; unused-node pruning; proofs (keep the statements) |
| `client_runtime` | `prim` + `define` + `step`/`html`/`subs` → `diff.js` + fixture → DOM mount/patch/events → ticks → refresh → Rust builders → example app → browser test | keyed moves (fall back to positional); adoption (fall back to rebuild, keeping slots); `fail` messages; the browser test |

## 12. Form controls and model-dependent reloads (GAP-7, GAP-10)

Written before the code, on `lane/islands-forms`. Where the code differs, the code wins and the
difference is noted here.

### 12.1 Form controls in the view (GAP-7)

**Need.** An island form with a `<select>` whose options come from the model, a `<textarea>`,
labelled controls, inline validation, and submit by procedure. Before this, island views had only
`button`, `form` and `input`.

**Rejected: new `Tag` variants for `select`, `option` and `textarea` in `cascabel_core`.**
`Html::element(Tag, Attrs, Html)` is public, so server code could then put any markup in a
`<textarea>` (whose content is raw text to the browser) or an `<option>` outside a `<select>`.
That would weaken the typed nesting of `Node<InForm>` / `Node<InSelect>`, which today is the only
way to write those elements. `label` is different: `Node::<InForm>::label(attrs, html).into_flow()`
already gives a `<label>` around any flow content, so **`Tag::Label` is added to the core** and
widens nothing.

**Builder (exact).**

```rattle
impl Builder {
    /// `<textarea attrs>value</textarea>`. The value is the element's text; bind it with
    /// `on_input(m)` like an input. No `Value` attribute is allowed on it (`BadView`).
    pub fn textarea(&mut self, attrs: Vec<Attr>, value: EStr) -> View
    /// `<select attrs>` with one `<option value="v">label</option>` per element `v` of `values`,
    /// the label being the element of `labels` at the same index (`""` past its end), and the
    /// option whose value equals `selected` marked `selected`. Options come from lists, so a
    /// static list is `push_str` on `empty_strs`. Bind with `on_input(m)`: the argument is the
    /// chosen value. Not allowed inside an `each_*` (`BadView`: that would be a nested Each).
    pub fn select(&mut self, attrs: Vec<Attr>, values: EStrs, labels: EStrs, selected: EStr) -> View
    /// `for="ID"`. Allowed only on a `Tag::Label` element; the id must be placed, in this view,
    /// on an `input`, `textarea` or `select` (`BadView` otherwise). `attr`/`attr_dyn` with
    /// `AttrName::For` are refused (`BadView`), so every `for` in an island is checked.
    pub fn label_for(&mut self, control: &Name) -> Attr
}
```

**Stored form (as built; it changed after review).** Each control is ONE token, a whole element
like `Void`:

```
Textarea(s, n, v)                        <textarea attrs>value</textarea>
Select(s, n, vs, ls, sel, os, label)     <select attrs> + one <option> per element of vs
```

`os` points at the two option attributes the builder writes, exactly
`[Dyn(Value, item), Flag(Selected, item == sel)]`, and `label` at the node `nth(ls, index)`;
`finish` checks both shapes (`check_selects`, `BadView`), a `Value` attribute on either control,
and a `Select` inside an `Each` (`BadView`). The first design wrote each control as an element run
(`Textarea Text Close`, `Select Each Choice Text Close EndEach Close`) that `render` rendered from
its first token and skipped; that could not be proved without making the run's shape part of
`Checked`'s invariant, so the run now exists only in `Checked::element_tokens()`, which expands each
control for the client backends:

```
Textarea(s, n, v)                    ->  Control(Textarea, s, n)  Text(v)  Close
Select(s, n, vs, _, _, os, label)    ->  Control(Select, s, n)  Each(vs, Index)  Control(Option, os, 2)
                                         Text(label)  Close  EndEach  Close
```

`Token::Control` appears only there: a view holding one fails `view_ok` (and `finish`, `BadView`).
The JavaScript and WebAssembly backends build every element from its own expanded token, so they
handle the controls like any element (one DOM node per token, the WebAssembly ref rule of
WASM-DESIGN.md §6.1 unchanged).

**Server render.** `render` builds both controls only through the core's typed builders, at their
one token: `Node::<InForm>::textarea(attrs, value).into_flow()` and
`Node::<InForm>::select(attrs, options).into_flow()` with each option from
`Node::<InSelect>::option(Attrs::new().set(Value, v).flag(Selected, v == sel), label)`. The core's
builders now state their bytes (`ensures`), and `render`'s spec (`specs.render_from` with
`k_textarea`/`k_select`, `textarea_bytes`, `select_bytes`, `options_upto`) gives the controls the
same bytes: **proved** (verified build of `client_expr`, no axioms, no unproved modules). That the
backends' expanded elements serialise to the same bytes is **tested** (differential traces on both
backends, headless Chromium), not proved.

**Browser side.** JavaScript: the run compiles to `{t: "textarea", c: [value]}` and
`{t: "select", c: values.map(...)}` vnodes; `runtime.js` sets a textarea's `value` property
whenever its text differs (a typed-in textarea no longer follows its text child). WebAssembly: the
run is built with the existing commands; `shim.js`'s `SETTEXT` also sets the parent textarea's
`value` when it differs. `selected` is already set as a property by both. A `select` whose model
value matches no option shows the browser's default (the first option): put a `""` option first
if the field may be empty.

**Guarantees.** No markup and no attribute comes from a raw string (enforced by types: the
builders take `EStr`/`EStrs` and typed names). Option labels and textarea text are escaped by the
core (enforced by types). `for`/`id` pairing and the select's option shape are checked by `finish`
(tested). Server render = spec render for the new controls: proved. Server render = JavaScript
render = WebAssembly DOM for the new controls: tested.

### 12.2 Re-fetching by the island's model (GAP-10)

**Need.** A live region on `/day/{date}` must re-fetch `/day/{date}/live` for its own date. Today
`reload` takes an `Href` fixed when the island is built, so every instance fetches the same URL.

**Design: a typed path with one hole, filled by the core's own path builder rules.**

```rattle
/// A route's path with exactly one parameter: literal segments, the hole, literal segments.
/// Every literal is `cascabel_core::is_literal_segment`. Private fields.
#[derive(Drop, Clone)] pub struct PathHole { /* before, after, text */ }
#[derive(Drop, Clone)] pub struct IntPath { /* PathHole with an integer hole */ }
#[derive(Drop, Clone)] pub struct TextPath { /* PathHole with a text hole */ }
impl IntPath  { pub fn from_pattern(pattern: &[u8]) -> Option<IntPath> }   // "/day/{d}/live"
impl TextPath { pub fn from_pattern(pattern: &[u8]) -> Option<TextPath> }
impl Builder {
    pub fn reload_int(&mut self, target: &Name, path: &IntPath, value: EInt, ok: Option<MsgTag>, fail: Option<MsgTag>) -> Effect
    pub fn reload_text(&mut self, target: &Name, path: &TextPath, value: EStr, ok: Option<MsgTag>, fail: Option<MsgTag>) -> Effect
}
/// The path the browser fetches for `value`, or `None` when the value is not a segment.
#[total] pub fn fill(hole: &PathHole, value: &Value) -> Option<Href>
```

Apps are meant never to write a pattern: `client_runtime::int_path(&Route1<u64>)` and
`client_runtime::text_path(&Route1<PathText>)` take the route value the router registers and read
its pattern (`RoutePattern::pattern`). This is a convention, not enforced by types:
`IntPath::from_pattern`/`TextPath::from_pattern` are public (`client_runtime`, another crate, calls
them), so code can pass any pattern string, and nothing yet checks that the route is registered
(the `link` check below). The result is still always a clean same-origin path made of the
pattern's literal segments and one encoded segment, no more than `reload(&Href)` allows. A route with no parameter or more than one has no
`IntPath`/`TextPath` (it panics at start-up, a programming error, like a bad route literal).

**Stored form.** `EffectSpec::ReloadAt { target, hole, value, ok, fail }`: `hole` indexes
`Checked::holes()`, `value` is a node of the hole's type that may read the message (`NEED_MSG`), as
call arguments do. `finish` checks the target is a slot (`BadEffect`), the node's type and need
(`BadEffect`) and the hole index.

**Filling, the same on every side.** `fill` is `PathBuilder::root()`, `push_segment` of each literal
before, of the value's segment, and of each literal after, then `finish`. The value's segment is
the decimal text of a non-negative `Int`, or the `Str` itself; a negative `Int`, or a `Str` that
`is_segment_value` refuses (empty, `.`, `..`, containing `/` or `\`), has no path. That is exactly
what `Route1<u64>::href` and `Route1<PathText>::href` build on the server, so a filled path always
names the route it came from. JavaScript: `P.path(before, after, v)` does the same with
`encodeURIComponent` plus `!'()*`, gives `null` for no path, and `runtime.js`'s reload dispatches
`fail` on `null` without fetching, after any reload still in flight for the same slot (a
`null` path waits in the slot's one-request queue like any reload, so the latest pick wins). WebAssembly: `ReloadAt` is refused
(`CompileError::Refused(Construct::ReloadAt)`) until the module can build the path itself; the
shim gains no URL logic.

**Guarantee (same-origin and CSP intact).** A filled path starts with `/`, its segments are the
route's literals and one percent-encoded segment with no `/`, `\`, `?`, `#` and no dot segment, so it
is a clean same-origin path under the route's pattern; it is fetched with
`credentials: "same-origin"` and `X-Cascabel-Fragment: 1` into a slot, exactly as `reload`. No
`Href` is ever built from a model string: the model contributes one segment, through the core's
encoder. Enforced by types (only `IntPath`/`TextPath` reach the builder, only `fill` makes the
path); the JavaScript encoder's agreement with `fill` is tested (differential cases including
`/`, `%`, `?`, `.`, `..`, non-ASCII). The CSP is unchanged.

**Not done here.** A model-dependent `url` attribute (`<a href>` with a hole) needs a new
`AttrSpec` in the proved render; `link`'s check of holes against the router (the link crate is
another lane's).

**Status (lane/islands-forms).** Built and tested on both backends for the controls, on the
JavaScript backend for `ReloadAt` (client/expr/USAGE.md). The verified builds of `client_expr` and
`core` pass (client/expr/PROOF-STATUS.md).
