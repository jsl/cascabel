# Cascabel: typed procedures, server push, and the schema-to-client bridge

**Status: design only.** Nothing in this file is implemented, compiled or proved. The only things run while writing it: the two hash vectors in §2.3 (FNV-1a in Python) and reading the existing sources. It is the contract between five lanes that work in parallel and cannot talk. Where it says **exactly**, do not deviate; if Rattle makes something impossible, keep the names and the observable formats (§2.3, §4, §5) and record the deviation in your crate's `README.md`.

Three features, one idea (Ur/Web's): a thing that crosses the client/server boundary is **declared once as a value**, and both ends are derived from that value.

1. **Procedures** (Ur/Web `rpc`, Topcoat `#[procedure]`): `Procedure::read` / `Procedure::write` → router registration, a client `call` effect, emitted JavaScript, a signature hash.
2. **Channels** (Ur/Web typed channels, Elm subscriptions): `Channel<T>` → `publish` from write handlers, a client `listen` subscription, server-sent events.
3. **Forms** (`cascabel_forms`): a cascabel-db `EntityDef` → form island with compiled client checks, a procedure codec, server glue over `Changeset`.

## 0. Lanes

| Lane | Folder | Language | New direct deps | Scratch / ports |
|---|---|---|---|---|
| `client_expr` | `client/expr/` | plain Rattle; new file `src/wire.rt` | none (still `cascabel_core`, `std`) | `$CASCABEL_SCRATCH/next/expr/` |
| `client_js` | `client/js/` | plain Rattle | none | `…/next/js/`, port 4741 |
| `client_runtime` | `client/runtime/`, `examples/stopwatch/` | `runtime.js` + Rust dialect | none | `…/next/runtime/`, ports 4721–4729 |
| `cascabel` | `server/` | Rust dialect; new `src/proc.rs`, `push.rs`, `sse.rs` | **`client_expr`** (for `wire` only) | `…/next/server/`, ports 4711–4719 |
| `cascabel_forms` | `forms/` (new), `examples/board/` (new) | plain Rattle root `src/lib.rt` + dialect module `src/glue.rs` | `cascabel_core`, `client_expr`, `cascabel`, external `db_schema` | `…/next/forms/`, ports 4731–4739 |

Rules for every lane:

- Edit only your folders. Nobody edits `core/`, `json/`, the root `build.sh`, `check-with-rattle.sh`, `check-with-rustc.sh` or `README.md`; those change at integration. **`cascabel_core` gets no new tag, attribute or header name in this round** (§8.4 and §6.4 are designed around that).
- Each lane ships its own `check-with-rattle.sh` in its folder (pattern: `client/js/check-with-rattle.sh`: one `rattle build --unproved` per binary, every crate from source, `OUT=` under your scratch). Never `/tmp`, never inside `$RATTLE_CHECKOUT/..`.
- A sibling's new surface may not exist yet when you compile. Build against a **stub copy in your scratch directory** written from the listings here; a stub never enters the repo. Say in your README which runs used stubs.
- The existing public API stays source-compatible except where §3.6 and §7.3 say **changed**. Existing self-checks, traces and goldens (`counter`, `stopwatch`, `notes`) must stay byte-identical.
- Crate order after integration: `cascabel_core`, `cascabel_json`, `client_expr`, `cascabel`, `client_js`, `client_runtime`, `db_schema` (external), `cascabel_forms`.
- No git writes. Report exactly what ran. Unproved builds only: every contract below is drafted.

## 1. Decisions

1. **The shared universe is a flat record of the island language's own five types.** A `Shape` is at most 32 named fields, each `Int`, `Bool`, `Str`, `Ints` or `Strs` with bounds. No nesting, no options, no user types. Reasons: it is exactly what an island can already hold and compute, so no new client value forms are needed; validation, encoding and hashing are single forward loops (house style: no recursion); and bounds live in the declaration, so "validated before the handler runs" has a definition. Lists of records travel as server-rendered HTML into a slot (decision 6), not as data.
2. **`wire` lives in `client_expr`** (`client_expr::wire`, plain Rattle). The builder must type-check calls against it, so it cannot sit above `client_expr`; `cascabel_core` and `cascabel_json` are frozen. The server gains one dependency, `client_expr`, and uses only `wire` and `Value`.
3. **A widget cannot use an unregistered procedure or channel: checked at assembly, and the check cannot be skipped.** An island records every `ProcSig`/`ChanSig` it uses. The only value that serves island JavaScript is `client_runtime::Linked`, and the only constructor is `Islands::link(self, &Router<S>)`, which fails unless every recorded signature is registered on that router with the same hash (the hash covers name, kind and both shapes). Unlinked islands are never served, so their code never runs. Why not "handle only through registration": the handle type has to live in `client_expr` (below the server), so the server could not be its only minter without inverting the layering or a trait the plain crates would have to carry; it would force islands to be built after the router, which rules out library islands (`cascabel_forms::island` is built from a schema alone); and a threaded handle would not catch a *changed* shape, which the hash does. Failure is a start-up error, like a duplicate route.
4. **Read or write is in the type.** `Procedure::read` returns `ReadProc<A, R>`, `Procedure::write` returns `WriteProc<A, R>`; `RouterBuilder::procedure` takes the first with a `&S` handler, `procedure_mut` the second with a `&mut S` handler. Both run under the origin check (a read over POST costs nothing to protect).
5. **Events are sequenced under the state write lock and delivered outside it.** A write handler queues into an `Outbox`. If and only if it returns `Ok`, the router assigns sequence numbers and enqueues to subscribers **before releasing the write lock**; socket writes happen on subscriber threads, under no state lock. This is the task's "queued during the handler, flushed after commit" with one refinement: sequencing inside the lock makes "the cursor a reader sees under the read lock" equal "the events of every write visible in that state", which is what makes replay exact (§5.3). A handler that returns `Err` publishes nothing. With cascabel-db the handler commits inside (`db.transaction(..)?`) and publishes after, so a failed transaction publishes nothing.
6. **Push carries small typed records; lists refresh as fragments.** A channel event is a `Shape` record ("something changed", an id, a count). The usual reaction is the new `Reload` effect: GET a fragment into a slot. Channel reactions should be idempotent (set, reload), not appends: delivery is at-least-once around resync.
7. **One event stream per page**, multiplexing every channel its islands listen to. Browsers allow six HTTP/1.1 connections per origin; one per channel would exhaust that in one tab.
8. **Effects stay data; `Call` has a guard.** Arms have no conditionals, and a form must not call when invalid, so `Call` carries a `when` Bool node. Nothing else is conditional.
9. **Reads of a reply are total.** Like `ArgInt`, a `RecInt` on a missing or mistyped payload reads 0. The typed builder makes the wrong read unwritable; the semantics stay total for the proofs and the differential test.
10. **Client checks are compiled, not interpreted.** `cascabel_forms` lowers the schema's rules into island expressions, so they go through the same evaluator, compiler and agreement statements as everything else. The theorem is one-directional (§8.3).

## 2. `client_expr::wire` (plain Rattle, `client/expr/src/wire.rt`, every function `#[total]`)

### 2.1 Types (exactly)

```rattle
pub const MAX_FIELDS: usize = 32;
pub const MAX_STR_BYTES: u32 = 65536;
pub const MAX_LIST: u32 = 1024;
pub const ERR_INVALID: i64 = 1;  pub const ERR_FORBIDDEN: i64 = 2;  pub const ERR_NOT_FOUND: i64 = 3;
pub const ERR_CONFLICT: i64 = 4; pub const ERR_TRANSPORT: i64 = 5;   // network, 5xx, 400, a reply that fails `dec`

/// Bounds are inclusive. Ints lie within ±MAX_INT and min <= max; byte and length caps are <= the constants above.
#[derive(Clone, Copy)] pub enum Bound {
    Int { min: i64, max: i64 },
    Bool,
    Str { max_bytes: u32 },                         // UTF-8 bytes
    Ints { max_len: u32, min: i64, max: i64 },
    Strs { max_len: u32, max_bytes: u32 },          // max_bytes per element
}
#[derive(Drop, Clone)] pub struct FieldShape { pub name: Name, pub bound: Bound }
/// At most MAX_FIELDS fields, distinct names, every bound well-formed. Private: only `new`/`empty` build one.
#[derive(Drop, Clone)] pub struct Shape { fields: Vec<FieldShape> }
impl Shape {
    pub fn new(fields: Vec<FieldShape>) -> Option<Shape>
    pub fn empty() -> Shape
    pub fn fields(&self) -> &[FieldShape]
    pub fn index_of(&self, name: &[u8]) -> Option<usize>
    pub fn ty(&self, i: usize) -> Option<Ty>
}
pub fn shape_eq(a: &Shape, b: &Shape) -> bool       // names and bounds, in order

#[derive(Clone, Copy)] pub enum WireCode { Missing, Unknown, WrongType, TooSmall, TooLarge, TooLong, TooMany }
/// "required" "unknown_field" "wrong_type" "too_small" "too_large" "too_long" "too_many" (db_schema's spellings where they exist)
pub fn wire_code_name(code: WireCode) -> &'static [u8]
#[derive(Drop, Clone)] pub struct WireIssue { pub field: Vec<u8>, pub code: WireCode }   // field "" = the record

/// Values in shape order, conforming to the shape it was made with. Private: only `new` builds one.
#[derive(Drop, Clone)] pub struct Record { values: Vec<Value> }
impl Record {
    /// Every issue, not the first: wrong count (Missing on ""), then per field WrongType / bounds.
    pub fn new(shape: &Shape, values: Vec<Value>) -> Result<Record, Vec<WireIssue>>
        ensures { (r : _) → result ≡ Ok r → specs.conforms shape.now r.values × r.values ≡ values }
    pub fn values(&self) -> &[Value]
    pub fn int(&self, i: usize) -> i64          // 0, false, empty for an absent or other-typed field
    pub fn bool(&self, i: usize) -> bool
    pub fn str(&self, i: usize) -> &[u8]
    pub fn ints(&self, i: usize) -> &[i64]
    pub fn strs(&self, i: usize) -> &[Vec<u8>]
}
/// `{"name":value,…}` in shape order, no spaces; ints decimal; strings through `cascabel_core::push_json_string`
/// (which escapes every byte below 0x20, so the output has no line break: §5.3 relies on it).
pub fn record_json(shape: &Shape, record: &Record, out: &mut Vec<u8>)

#[derive(Clone, Copy)] pub enum ProcKind { Read, Write }
#[derive(Drop, Clone)] pub struct ProcSig { name: Name, kind: ProcKind, args: Shape, result: Shape, hash: Vec<u8> }
impl ProcSig {
    pub fn new(name: Name, kind: ProcKind, args: Shape, result: Shape) -> ProcSig      // computes the hash
    pub fn name(&self) -> &Name;  pub fn kind(&self) -> ProcKind
    pub fn args(&self) -> &Shape; pub fn result(&self) -> &Shape
    pub fn hash(&self) -> &[u8]                  // 16 lowercase hex digits
    pub fn path(&self) -> Vec<u8>                // "/_cascabel/rpc/NAME": the only place this path is spelled
}
#[derive(Drop, Clone)] pub struct ChanSig { name: Name, event: Shape, hash: Vec<u8> }
impl ChanSig {
    pub fn new(name: Name, event: Shape) -> ChanSig
    pub fn name(&self) -> &Name;  pub fn event(&self) -> &Shape;  pub fn hash(&self) -> &[u8]
    pub fn key(&self) -> Vec<u8>                 // "NAME.HASH": the `ch` query value and the link key
}
pub const EVENTS_PATH: &[u8] = b"/_cascabel/events";
pub fn sig_text(sig: &ProcSig) -> Vec<u8>;  pub fn chan_text(sig: &ChanSig) -> Vec<u8>;  pub fn fnv1a_hex(text: &[u8]) -> Vec<u8>
```

`Value` is `client_expr::Value`; a `Str` must be valid UTF-8 (the JSON decoder guarantees it for decoded input). Conformance: `Int` within `[min, max]`; `Str` at most `max_bytes` bytes; lists at most `max_len` long with every element in bounds.

### 2.2 Why bounds are in the shape

A procedure is a public endpoint. The shape is the minimum the framework enforces before any app code runs, and the same bounds become the emitted reply validator (§4), so neither end trusts the other's data beyond its declaration.

### 2.3 Signature text and hash (exactly)

```
proc 1 NAME r|w\n            chan 1 NAME\n
a FIELD BOUND\n   per argument field, in order        e FIELD BOUND\n   per event field
r FIELD BOUND\n   per result field
BOUND = int MIN MAX | bool | str MAXBYTES | ints MAXLEN MIN MAX | strs MAXLEN MAXBYTES      (decimal, single spaces)
```

Hash: FNV-1a 64 (offset `0xcbf29ce484222325`, prime `0x100000001b3`, `u64::wrapping_mul`), as 16 lowercase hex digits. Vectors (computed in Python while writing this): the text `proc 1 save_lap w\na elapsed_ms int 0 31536000000\nr count int 0 9007199254740991\n` hashes to `7144cc62abb20877`; `chan 1 laps\ne count int 0 9007199254740991\n` to `975604f5868c7ef3`; the empty text to `cbf29ce484222325`. The hash is a version tag for honest stale pages. It is not a secret and not authentication.

## 3. `client_expr`: language additions

### 3.1 Stored form (add exactly; existing variants and their order unchanged, new ones appended)

```rattle
pub enum Payload { None, Int, Str, Rec(u32), Err }           // Rec: index into shapes()
pub enum UnOp { Not, Neg, Show, Pad2, IsEmpty, Len, Utf8Len, IsInt, ToInt }
pub enum Node { /* existing */ …,
    RecInt(u32), RecBool(u32), RecStr(u32), RecInts(u32), RecStrs(u32),   // strings() index of the field name; NEED_MSG
    ErrCode, ErrIssue(u32),                                               // strings() index of the field name; NEED_MSG
}
pub enum EffectSpec {
    Refresh { form: u32, target: u32, ok: i32, fail: i32 },
    Call { call: u32, ok: i32, fail: i32 },                  // calls() index; ok/fail are message tags, never -1
    Reload { target: u32, href: u32, ok: i32, fail: i32 },   // ids() index of a Slot, hrefs() index; tags or -1
}
#[derive(Clone, Copy)] pub struct CallSpec { pub proc: u32, pub when: u32, pub args_start: u32 }
    // procs() index; a Bool node; call_args()[args_start .. args_start + procs()[proc].args().fields().len()], in shape order
#[derive(Clone, Copy)] pub struct ListenSpec { pub chan: u32, pub active: u32, pub msg: u32, pub resync: i32 }
#[derive(Drop, Clone)] pub enum Arg { None, Int(i64), Str(Vec<u8>), Rec(Vec<Value>), Err(ErrArg) }   // Rec: positional, in the message's shape order
#[derive(Drop, Clone)] pub struct ErrArg { pub code: i64, pub issues: Vec<IssueText> }
#[derive(Drop, Clone)] pub struct IssueText { pub field: Vec<u8>, pub code: Vec<u8>, pub message: Vec<u8> }
pub const MAX_CALLS: usize = 32;  pub const MAX_LISTENS: usize = 16;  pub const MAX_INT_DIGITS: usize = 15;
```

### 3.2 Handles and builder (add)

```rattle
#[derive(Clone, Copy)] pub struct MsgRec { tag: u32, shape: u32 }     // payload: a record of one Shape
#[derive(Clone, Copy)] pub struct MsgErr { tag: u32 }                 // payload: a procedure error
#[derive(Clone, Copy)] pub struct CallArg { name: u32, value: u32, ty: Ty }
impl MsgRec { pub fn tag(self) -> MsgTag }                            // also MsgErr
impl Builder {
    pub fn msg_rec(&mut self, name: Name, shape: &Shape) -> MsgRec
    pub fn msg_err(&mut self, name: Name) -> MsgErr
    pub fn rec_int(&mut self, m: MsgRec, field: &[u8]) -> EInt        // rec_bool, rec_str, rec_ints, rec_strs
    pub fn err_code(&mut self, m: MsgErr) -> EInt                     // ERR_* ; 0 for any other payload
    pub fn err_issue(&mut self, m: MsgErr, field: &[u8]) -> EStr      // message of the first issue on `field` ("" = base), else ""
    pub fn utf8_len(&mut self, a: EStr) -> EInt
    pub fn is_int(&mut self, a: EStr) -> EBool
    pub fn to_int(&mut self, a: EStr) -> EInt
    pub fn with_int(&mut self, name: &[u8], v: EInt) -> CallArg       // with_bool, with_str, with_ints, with_strs
    pub fn call(&mut self, proc: &ProcSig, when: EBool, args: Vec<CallArg>, ok: MsgRec, fail: MsgErr) -> Effect
    pub fn reload(&mut self, target: &Name, href: &Href, ok: Option<MsgTag>, fail: Option<MsgTag>) -> Effect
    pub fn listen(&mut self, chan: &ChanSig, active: EBool, msg: MsgRec, resync: Option<Msg>)
}
```

`rec_*` with a field that the message's shape lacks, or has at another type, records `BadHandle`. The task's `call(proc, args_expr, on_ok, on_err)` is `call` with `when = b.bool(true)`.

### 3.3 Checker (add to `CheckError`: `BadCall`, `BadListen`)

`finish` also establishes (and `well_formed` should say):

- `BadCall`: the args do not name every field of `proc.args()` exactly once at its type; `ok`'s shape is not `shape_eq` to `proc.result()`; `fail` is not `Payload::Err`; two `ProcSig`s with one name and different hashes; more than `MAX_CALLS`; `when` or an argument needs more than `NEED_MSG`.
- `BadListen`: the message's shape is not `shape_eq` to `chan.event()`; `active` needs anything; the same channel twice; more than `MAX_LISTENS`; two `ChanSig`s with one name and different hashes.
- `BadEffect` (extended): a `Reload` target that is not the id of a `Slot` in this view.
- `BadEvent` (unchanged rule): `On(Click | Submit)` needs `Payload::None`, `On(Input)` needs `Payload::Str`; so a `Rec`/`Err` message can never be a DOM event's message, an `every` tick or the mount message.
- `procs()` and `chans()` hold each distinct signature once, in first-use order; `shapes()` each distinct message shape.

```rattle
impl Checked {   // add
    pub fn shapes(&self) -> &[Shape];        pub fn procs(&self) -> &[ProcSig];   pub fn chans(&self) -> &[ChanSig]
    pub fn calls(&self) -> &[CallSpec];      pub fn call_args(&self) -> &[u32];   pub fn listens(&self) -> &[ListenSpec]
}
```

### 3.4 Semantics (server evaluator; §4 gives the JavaScript)

| Node | Meaning |
|---|---|
| `Utf8Len(s)` | the number of bytes of `s` (clamped to `MAX_INT`) |
| `IsInt(s)` | `s` matches `-?[0-9]{1,15}` exactly (`MAX_INT_DIGITS`), so the value is below 2^53 |
| `ToInt(s)` | if `IsInt(s)`, its decimal value (`-0` is 0, leading zeros allowed); else 0 |
| `RecInt(f)` … `RecStrs(f)` | with `Arg::Rec(values)` and the message's shape having `f` at index `i` with this type and `values[i]` of this type: that value (ints clamped). Otherwise 0, false, empty |
| `ErrCode` | with `Arg::Err(e)`: `e.code` clamped; otherwise 0 |
| `ErrIssue(f)` | with `Arg::Err(e)`: the `message` of the first issue whose `field` equals `f`; otherwise empty |

```rattle
pub struct Step { pub model: Model, pub effects: Vec<EffectSpec>, pub call_args: Vec<Vec<Value>> }   // CHANGED: one field added
#[total] pub fn active_listens(c: &Checked, m: &Model) -> Vec<bool>
#[total] pub fn effects_json(c: &Checked, s: &Step) -> Vec<Vec<u8>>     // one per fired effect, with call arguments
```

Trace JSON (`client/DESIGN.md` §9): a step gains `"listens":[bool,…]` (`active_listens`); `msg.arg` for `Arg::Rec` is the `record_json` object of the message's shape, for `Arg::Err` it is `{"e":CODE,"i":[["field","code","message"],…]}`; `effects` is `effects_json`.

`step`: a `Call` whose `when` is false is **omitted** from `effects`; `call_args[k]` holds the evaluated arguments of the k-th `Call` that is present, in shape order. `effects_json` forms (exactly): `["refresh","FORM","TARGET",OK,FAIL]` (unchanged), `["call",K,{"field":value,…},OK,FAIL]` (`K` = `procs()` index; the object is `record_json` text), `["reload","TARGET","/href",OK,FAIL]`. `effect_json` stays for `Refresh` and `Reload`.

### 3.5 Strings are well-formed

Every string that enters a model (an `Input` argument, a reply) is well-formed UTF-16 in the browser: the runtime replaces a lone surrogate by U+FFFD at entry (§7.1). With that, `Utf8Len` in the browser equals the byte count the server sees after JSON transport. This closes the "lone surrogate" gap of `client/DESIGN.md` §10 for input events.

### 3.6 Examples (add to `examples.rs`; existing three functions unchanged byte for byte)

```rust
pub fn save_lap_sig() -> ProcSig     // Write, args {elapsed_ms: Int 0..=31536000000}, result {count: Int 0..=MAX_INT}; hash 7144cc62abb20877
pub fn laps_sig() -> ChanSig         // event {count: Int 0..=MAX_INT}; hash 975604f5868c7ef3
pub fn stopwatch_laps(stop: &Href, laps: &Href) -> Checked    // §9.2: name "stopwatch", the old island plus laps
pub fn echo_form() -> Checked        // a 2-field island using is_int/to_int/utf8_len/call-with-guard/err_issue, for traces
```

## 4. `client_js`: emitted JavaScript (contract with `client_runtime`; exactly, whitespace free)

Three new properties in the `C.define` object, each present **only if non-empty**, so existing islands compile to the same bytes:

```js
procs: [{n: "save_lap", u: "/_cascabel/rpc/save_lap", w: 1, s: "7144cc62abb20877",
         dec: function (v) { return (P.vRec(v) && P.vInt(v, "count", 0, 9007199254740991)) ? {count: v.count} : null; }}],
chans: [{n: "laps", s: "975604f5868c7ef3",
         dec: function (v) { return (P.vRec(v) && P.vInt(v, "count", 0, 9007199254740991)) ? {count: v.count} : null; }}],
listens: function (m) { const t9 = true; return [[0, t9, 8, 9]]; }     // [chans index, active, message tag, resync tag or -1]
```

- `procs`/`chans` follow `Checked::procs()`/`chans()` order; `w` is 1 for a write, 0 for a read; `u` is `ProcSig::path()`, `s` the hash, both through `Js::string`.
- `dec` is the compiled reply validator: `P.vRec(v) && ` one test per field in shape order, then an object literal that copies **only** the declared fields. Tests: `P.vInt(v, "f", MIN, MAX)`, `P.vBool(v, "f")`, `P.vStr(v, "f", MAXBYTES)`, `P.vInts(v, "f", MAXLEN, MIN, MAX)`, `P.vStrs(v, "f", MAXLEN, MAXBYTES)`. An empty shape gives `P.vRec(v) ? {} : null`. Field reads use the existing member rule (`v.f` or `v["f"]`).
- Effects in `update`'s result: `["call", K, {field: tN, …}, OK, FAIL]` with the argument object in shape order, wrapped as `(tW ? [...] : null)` where `tW` is the `when` node. `["reload", "TARGET", "/href", OK, FAIL]`. The runtime and `diff.js` drop `null` effects.
- `listens` declares its reached nodes like `subs` does.

| Node | Emitted | `P` function (in `runtime.js`) |
|---|---|---|
| `Utf8Len` | `P.utf8len(a)` | per UTF-16 unit: below 0x80 → 1; below 0x800 → 2; a high surrogate followed by a low one → 4 for the pair; anything else → 3 |
| `IsInt` | `P.isInt(a)` | `/^-?[0-9]{1,15}$/.test(a)` |
| `ToInt` | `P.toInt(a)` | `P.isInt(a) ? Number(a) + 0 : 0` |
| `RecInt(f)` | `P.fint(p, "f")` | own property, `Number.isSafeInteger` → the value, else 0 |
| `RecBool` `RecStr` | `P.fbool(p, "f")` `P.fstr(p, "f")` | own property of that `typeof`, else `false` / `""` |
| `RecInts` `RecStrs` | `P.fints(p, "f")` `P.fstrs(p, "f")` | own property and an array, else `[]` |
| `ErrCode` | `P.ecode(p)` | `p` is an object with own numeric `e` → `e`, else 0 |
| `ErrIssue(f)` | `P.eissue(p, "f")` | first `[field, code, message]` in `p.i` with `field === "f"` → `message`, else `""` |

Payload values at run time: a record is the object `dec` returned; an error is `{e: CODE, i: [[field, code, message], …]}`. All `P.f*`/`P.v*` test **own** properties (`Object.prototype.hasOwnProperty.call`): a field may be named `constructor`. AnTT side: add the new `Prim`s to `specs/Js.antt` with the meanings of §3.4; `agree_node` covers them; add `agree_calls` (fired effects and arguments equal `effects_json`) and `agree_listens` as stated holes.

## 5. Wire protocol (contract between `cascabel` and `runtime.js`; exactly)

### 5.1 Procedure request

`POST /_cascabel/rpc/NAME`, headers `Content-Type: application/json`, `X-Cascabel-Sig: HASH`, body = the argument record as one JSON object (any key order). Both read and write procedures use POST.

The server, in this order:

1. Route match (another method: 405, as today).
2. Origin policy (`origin_allowed`), for reads and writes alike → 403 `forbidden`.
3. `X-Cascabel-Sig` absent or not equal to the registered hash → 409 `stale`.
4. Content type not `application/json` → 415 `bad_request`. Body through `cascabel_json::decode_with` (depth 3, input 262144 bytes, duplicate keys refused) → 400 `bad_request`.
5. Shape validation: the value is an object; no unknown key (`unknown_field`); every field present (`required`); an `Int` is a JSON number with integer text that `as_i64` accepts; then `Record::new` → 422 `invalid` with every issue.
6. The codec's `dec` (§6.1); `None` → 422 `invalid` with one base issue `malformed`.
7. Take the lock (read or write) and run the handler.
8. `Err(e)` → §5.2; the outbox is dropped.
9. `Ok(r)`: for a write, flush the outbox to the hub **while still holding the write lock** (decision 5), then unlock. Encode `r`; a result that does not conform to its shape is a program bug → 500 `internal` (the write and its events stand).

### 5.2 Procedure response

Always `Content-Type: application/json`, `Cache-Control: no-store`. Bodies (exactly):

| Status | Body | `ProcError` | Client |
|---|---|---|---|
| 200 | `{"ok":{…result record…}}` | | `dec` passes → dispatch `ok` with the record; `dec` fails → `fail` with `ERR_TRANSPORT` |
| 422 | `{"err":"invalid","issues":[["field","code","message"],…]}` | `Invalid(issues)` | `fail`, `{e: 1, i: issues}` |
| 403 | `{"err":"forbidden"}` | `Forbidden` | `fail`, `e: 2` |
| 404 | `{"err":"not_found"}` | `NotFound` | `fail`, `e: 3` |
| 409 | `{"err":"conflict"}` | `Conflict` | `fail`, `e: 4` |
| 409 | `{"err":"stale"}` | (framework) | reload the page once (§7.1); if it already reloaded for this, `fail` with `e: 5` |
| 400, 415, 500 | `{"err":"bad_request"}` / `{"err":"internal"}` | `Internal(msg)` → 500, `msg` logged, not sent | `fail`, `e: 5` |

A base issue has field `""`. Wire-level issues use `wire_code_name` and the code as message. At most 64 issues are sent.

### 5.3 Event stream

`GET /_cascabel/events?ch=NAME.HASH&ch=…[&since=EPOCH.SEQ]`, at most 16 `ch`. Cursor = the `Last-Event-ID` header if present, else `since`, else none. Cursor text: `EPOCH.SEQ`, both decimal `u64`; `EPOCH` is the hub's creation time in milliseconds, so a restarted server never matches an old cursor.

Handshake, under the state **read** lock: origin policy (a non-browser client passes, as for writes) → 403; unknown channel → in-band `stale`; hash mismatch → in-band `stale`; the channel's `allow(&Cx, &S)` returns `Err` → in-band `denied`; hub full → 503. Otherwise `200`, `Content-Type: text/event-stream`, `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, `Connection: close`, no `Content-Length`, and frames:

```
retry: 2000\n\n                                         first, once
id: E.S\nevent: c-NAME\ndata: {…record_json…}\n\n       a channel event (one data line: the JSON has no line break)
id: E.HEAD\nevent: resync\ndata: 1\n\n                  events were missed; refetch what you show
id: E.HEAD\nevent: hb\ndata: 1\n\n                      heartbeat, every heartbeat_ms of silence (moves the cursor on quiet channels)
event: stale\ndata: 1\n\n   |   event: denied\ndata: 1\n\n     in-band refusal; the server then closes
```

In-band refusals exist because `EventSource` cannot read a status code or set a header. One global sequence counts every event on every channel, so one cursor covers all of a page's channels.

**Replay.** The hub keeps the last `replay_events` (256) events, at most `replay_bytes` (262144). On subscribe, atomically under the hub lock:

- no cursor, another epoch, `seq > head`, or `seq + 1` older than the oldest retained event, or more missed frames than the subscriber queue holds → first frame is `resync`;
- otherwise the retained events after `seq` on the subscribed channels are queued, in order. Nothing missed → nothing sent.

A page rendered by Cascabel carries its cursor (`cursor_meta`, §7.3), read under the same read lock as the data it shows, so its first connection replays exactly the writes that happened after the render: no gap and no resync. A page without the meta tag gets a `resync` first (conservative).

**Slow consumers.** Each subscriber has a bounded queue (`queue_events`, 64 frames). If a publish finds it full, the queue is cleared and the subscriber is marked lagged: its next frame is `resync`, then live events continue. A socket write that blocks longer than `write_timeout_ms` (5000) closes the connection; the browser reconnects with `Last-Event-ID`. An event larger than `max_event_bytes` (4096) is refused at `publish`. A dead client is noticed at the next write, so within one heartbeat.

## 6. Crate `cascabel` (server, Rust dialect)

### 6.1 `proc.rs`

```rust
pub use client_expr::wire::{self, Bound, ChanSig, FieldShape, ProcKind, ProcSig, Record, Shape, WireIssue};
pub use client_expr::{Name, Value};

/// A value-level codec: a shape plus two plain functions. The framework always checks the shape; `enc`/`dec` only
/// move between `T` and positional values, so they hold no validation logic. `Clone` is implemented by hand (no `T: Clone`).
pub struct Codec<T> { shape: Shape, enc: fn(&T) -> Vec<Value>, dec: fn(&Record) -> Option<T> }
impl<T> Codec<T> {
    pub fn new(shape: Shape, enc: fn(&T) -> Vec<Value>, dec: fn(&Record) -> Option<T>) -> Codec<T>;
    pub fn shape(&self) -> &Shape;
    pub fn encode(&self, value: &T) -> Result<Record, Vec<WireIssue>>;   // enc, then Record::new(shape, ..)
    pub fn decode(&self, record: &Record) -> Option<T>;
}
pub mod codec {
    pub fn unit() -> Codec<()>;                                          // the empty shape
    pub fn record(shape: Shape) -> Codec<Record>;                        // dynamic: the record itself (cascabel_forms uses it)
    pub fn int(field: &'static str, min: i64, max: i64) -> Codec<i64>;   // one-field shapes
    pub fn text(field: &'static str, max_bytes: u32) -> Codec<String>;
    pub fn shape(fields: &[(&'static str, Bound)]) -> Shape;             // panics on a bad name or bound: a program bug
}
#[derive(Clone, Debug)] pub struct Issue { pub field: String, pub code: String, pub message: String }
#[derive(Clone, Debug)] pub enum ProcError { Invalid(Vec<Issue>), Forbidden, NotFound, Conflict, Internal(String) }
impl ProcError { pub fn invalid(field: &str, code: &str, message: &str) -> ProcError; pub fn status(&self) -> u16; }

pub struct Procedure<A, R> { /* PhantomData only: a namespace for the two constructors */ }
pub struct ReadProc<A, R> { /* sig, args: Codec<A>, result: Codec<R> */ }
pub struct WriteProc<A, R> { /* same */ }
impl<A, R> Procedure<A, R> {
    pub fn read(name: &'static str, args: Codec<A>, result: Codec<R>) -> ReadProc<A, R>;    // panics unless `name` is a `Name`
    pub fn write(name: &'static str, args: Codec<A>, result: Codec<R>) -> WriteProc<A, R>;
}
impl<A, R> ReadProc<A, R> { pub fn sig(&self) -> &ProcSig; }             // also WriteProc; `sig()` is what `Builder::call` takes
pub type ProcReadFn<S, A, R> = fn(&Cx, &S, A) -> Result<R, ProcError>;
pub type ProcWriteFn<S, A, R> = fn(&Cx, &mut S, A, &mut Outbox) -> Result<R, ProcError>;
pub fn record_from_json(shape: &Shape, json: &cascabel_json::Json) -> Result<Record, Vec<WireIssue>>;   // §5.1 step 5
pub fn proc_response(result: Result<&Record, &ProcError>, shape: &Shape) -> Response;                    // §5.2
```

### 6.2 Router (`router.rs`, add)

```rust
impl<S: 'static> RouterBuilder<S> {
    pub fn procedure<A: 'static, R: 'static>(self, proc: &ReadProc<A, R>, handler: ProcReadFn<S, A, R>) -> RouterBuilder<S>;
    pub fn procedure_mut<A: 'static, R: 'static>(self, proc: &WriteProc<A, R>, handler: ProcWriteFn<S, A, R>) -> RouterBuilder<S>;
    pub fn channel<T: 'static>(self, chan: &Channel<T>, allow: fn(&Cx, &S) -> Result<(), ProcError>) -> RouterBuilder<S>;
    /// A classic write handler that may publish (the stopwatch's form post).
    pub fn post_pub<P: RoutePattern>(self, path: P, handler: fn(&Cx, &mut S, &mut Outbox) -> Result<Response, Error>) -> RouterBuilder<S>;
    pub fn push_config(self, config: PushConfig) -> RouterBuilder<S>;
}
impl<S> Router<S> {
    pub fn procedures(&self) -> Vec<ProcSig>;      // what `Islands::link` checks against
    pub fn channels(&self) -> Vec<ChanSig>;
    pub fn hub(&self) -> &Arc<Hub>;
}
impl Cx { pub fn event_cursor(&self) -> &str; }    // "EPOCH.SEQ", read under the handler's lock; "0.0" for a hand-built Cx
```

- A procedure is stored type-erased: `Box<dyn Fn(&Cx, &S, &Record) -> Result<Record, ProcError> + Send + Sync>` capturing the two codecs and the handler (`Box<dyn FnOnce .. + Send>` is known to compile: cascabel-db `pool.rs`). If `dyn Fn` with reference arguments does not, fall back to registering only `Record → Record` functions and let typed handlers call `codec.decode` themselves; keep the two method names.
- Registering a procedure registers `POST` at `sig.path()` through the existing duplicate check, so a name used twice panics. `build()` adds `GET /_cascabel/events` when at least one channel is registered, creates the `Hub`, and panics on a duplicate channel name.
- Dispatch sets the cursor on `Cx` after taking the read lock for `Page`, `Read` and read-procedure endpoints, and after taking the write lock for writes.
- Lock order: state lock → hub lock → one subscriber's queue lock. Nothing does socket IO under any of them.

### 6.3 `push.rs`: channels, outbox, hub

```rust
pub struct Channel<T> { /* sig: ChanSig, codec: Codec<T> */ }
impl<T> Channel<T> { pub fn new(name: &'static str, event: Codec<T>) -> Channel<T>; pub fn sig(&self) -> &ChanSig; }

/// Pending events of one handler run. Only the router creates and flushes one.
pub struct Outbox { /* registered channel table, pending: Vec<(usize, Vec<u8>)> */ }
impl Outbox {
    /// Encodes and checks the event now. `Internal` if the channel is not registered on this router (name + hash),
    /// the value does not conform to its shape, the frame exceeds max_event_bytes, or more than 64 are pending.
    pub fn publish<T>(&mut self, chan: &Channel<T>, value: &T) -> Result<(), ProcError>;
    pub fn len(&self) -> usize;
}
#[derive(Clone, Copy)] pub struct PushConfig {
    pub replay_events: usize, pub replay_bytes: usize, pub queue_events: usize, pub max_subscribers: usize,
    pub heartbeat_ms: u64, pub write_timeout_ms: u64, pub max_event_bytes: usize,
}   // defaults: 256, 262144, 64, 256, 15000, 5000, 4096
pub fn default_push_config() -> PushConfig;
#[derive(Clone, Copy, PartialEq, Debug)] pub struct Cursor { pub epoch: u64, pub seq: u64 }
impl Cursor { pub fn parse(text: &str) -> Option<Cursor>; pub fn text(&self) -> String; }

pub struct Hub { /* Mutex<{ head, ring: VecDeque<(seq, channel, Arc<Vec<u8>>)>, subscribers }>, config, epoch, counters */ }
impl Hub {
    pub fn new(channels: Vec<ChanSig>, config: PushConfig, epoch: u64) -> Hub;
    pub fn cursor(&self) -> Cursor;
    /// Assigns consecutive sequence numbers, formats each frame once, appends to the ring, and offers it to every
    /// subscriber of its channel (clear-and-mark-lagged on a full queue). Never blocks on IO.
    pub fn publish_all(&self, pending: Vec<(usize, Vec<u8>)>);
    pub fn subscribe(&self, channels: &[usize], since: Option<Cursor>) -> Option<Subscription>;   // None: max_subscribers reached
    pub fn stats(&self) -> HubStats;       // subscribers, head, published, lagged, resyncs
}
/// One listener. Dropping it unsubscribes (if `impl Drop` is refused in the dialect: `Hub::unsubscribe(id)`, called by sse.rs).
pub struct Subscription { /* id, Arc<{ Mutex<VecDeque<Delivery>>, Condvar }>, Arc<Hub> */ }
impl Subscription {
    pub fn next(&self, timeout_ms: u64) -> Delivery;     // blocks; `Idle` after the timeout
    pub fn try_next(&self) -> Option<Delivery>;          // never blocks: the reactor seam
}
pub enum Delivery { Frame(Arc<Vec<u8>>), Resync(Cursor), Idle(Cursor) }
```

### 6.4 `sse.rs`, `http.rs`, `server.rs`

```rust
/// A streaming body. `subscription: None` is an in-band refusal: write the preamble and close.
pub struct EventStream { pub preamble: Vec<u8>, pub subscription: Option<Subscription>, pub heartbeat_ms: u64, pub write_timeout_ms: u64 }
pub struct Response { pub status: u16, pub headers: Vec<(HeaderName, HeaderValue)>, pub body: Vec<u8>,
                      pub stream: Option<Arc<EventStream>> }              // CHANGED: one field added; `Response::new` sets None
impl Response { pub fn stream_head(&self) -> Vec<u8>; }                  // status line + headers + nosniff + Connection: close, no Content-Length
pub fn frame(cursor: Cursor, event: &str, data: &[u8]) -> Vec<u8>;       // the formats of §5.3
pub fn run(stream: &mut TcpStream, response: &Response);                 // head, preamble, then the loop below
```

`Router::handle` still returns a `Response` without touching a socket, so tests drive a subscription through `response.stream` and `Subscription::try_next`. `server::handle_connection` checks `response.stream`: if set, it calls `sse::run` instead of `to_bytes`. `run`: set the write timeout; write head and preamble; then `loop { match sub.next(heartbeat_ms) { Frame(b) => write b, Resync(c) => write frame(c, "resync", b"1"), Idle(c) => write frame(c, "hb", b"1") } }`, returning on the first write error. Only existing `HeaderName`s are used.

### 6.5 Cost, and the reactor seam

Each open page holds **one OS thread** parked in `Subscription::next`, plus its socket and at most 64 queued frames (frames are shared `Arc<Vec<u8>>`, formatted once). The thread is the ordinary connection thread, so it has the default stack reservation (virtual; a parked thread touches a few pages). A publish does one mutex pass over the channel's subscribers and one condvar notify each; every subscriber also wakes once per `heartbeat_ms`. `max_subscribers` (256) bounds all of it; past it the handshake answers 503. Each procedure call is still its own connection and thread (`Connection: close`). This is fine for a demo and wrong for thousands of tabs.

The seam for the later epoll reactor (the Topcoat/tokio shape): the hub never sees a socket. Everything a transport needs is `Hub::publish_all`, `Hub::subscribe` and `Subscription::{next, try_next}`; the blocking loop is confined to `sse::run`. A reactor replaces `run` with: register the socket, give the subscription a waker instead of a condvar (one `eventfd` write per notify), and on wake drain `try_next` into a per-connection write buffer. `Response.stream` is the hand-off point in both designs. Not built now.

## 7. Crate `client_runtime`

### 7.1 `runtime.js` (add; budget 430 lines total; still no `eval`, no inline handlers)

- **`Cascabel.prim`**: the `P` functions of §4, plus `vRec`, `vInt`, `vBool`, `vStr` (a string whose `utf8len` is within the cap), `vInts`, `vStrs` (own property, right type, bounds).
- **`enter(x)`**: a string argument is made well-formed (`toWellFormed()` when present, else a replace of lone surrogates by `\uFFFD`); numbers as today; objects pass through.
- **Effects**: `null` entries are skipped.
  - `["call", K, args, ok, fail]`: `pr = def.procs[K]`; `fetch(pr.u, {method: "POST", credentials: "same-origin", headers: {"Content-Type": "application/json", "X-Cascabel-Sig": pr.s}, body: JSON.stringify(args)})`; read the body as JSON whatever the status; apply the table of §5.2. Issues are sanitised to at most 64 triples of strings. A network error or a non-JSON body is `{e: 5, i: []}`. Do not dispatch into an island whose wrapper is no longer connected. No retry, no ordering between calls.
  - `["reload", target, url, ok, fail]`: `fetch(url, {headers: {"X-Cascabel-Fragment": "1"}, credentials: "same-origin"})`; on 2xx `text/html`, set the slot's children, `mountAll(target)`, dispatch `ok`; else `fail`. One request per target at a time: a reload asked for while one is in flight runs once more when it ends.
  - **stale**: `sessionStorage["cascabel-stale"]` holds the time of the last reload; if it is older than 10 s, set it and `location.reload()`; otherwise treat as `e: 5` (no reload loop).
- **Push** (one manager per page): after every dispatch and mount, `syncListens` collects `def.listens(model)` over all mounted islands. If the set of active channel keys (`n + "." + s`) changed, on the next tick close the `EventSource` and open `new EventSource("/_cascabel/events?ch=…&ch=…" + (last ? "&since=" + last : ""))`; with no active channel, none is open. `last` starts as the content of `<meta name="cascabel-cursor">` if present. Listeners: `c-NAME` → `last = e.lastEventId`, `v = dec(JSON.parse(e.data))`, and if not `null` dispatch the message to every island listening on it; `resync` → update `last`, dispatch each active listen's resync tag (if not -1); `hb` → update `last`; `stale` → close, then the stale rule; `denied` → close, warn, do not retry. `onerror` with `readyState === 2`: reopen after 2 s, doubling to 60 s, with `since=last`.
- **Exports for Node tests** (no DOM): `Cascabel.listens(name, model)`, `Cascabel._call(proc, args, done)` (uses global `fetch`), `Cascabel._push` (uses global `EventSource`).

### 7.2 Tests in `test/`

`diff.js` learns the `listens` column, object arguments and the `null`-filtered effect list. New: `rpc.js` (fake `fetch`: every row of §5.2, a tampered reply, stale); `push.js` (fake `EventSource`: replay order, resync, hb, reconnect with `since`, channel-set change); `es_shim.js` (a 30-line `EventSource` over `fetch` streaming, so Node can talk to the real server); `fake_server.js` (a Node `http` server speaking §5 exactly, so this lane does not wait for `cascabel`).

### 7.3 Rust side (`src/lib.rs`)

```rust
impl Islands { pub fn link<S>(self, router: &Router<S>) -> Result<Linked, Vec<LinkError>>; }   // add/try_add unchanged; `respond` moves to Linked
/// The only value that serves island JavaScript. Only `Islands::link` builds one.
pub struct Linked { /* the islands */ }
impl Linked { pub fn respond(&self, file: &str) -> Result<Response, Error>; }
pub trait HasIslands { fn islands(&self) -> &Linked; }                    // CHANGED: was &Islands
#[derive(Clone, Copy, Debug, PartialEq)] pub enum LinkProblem { UnknownProcedure, ProcedureChanged, UnknownChannel, ChannelChanged }
#[derive(Clone, Debug)] pub struct LinkError { pub island: String, pub name: String, pub problem: LinkProblem }
pub fn cursor_meta(cx: &Cx) -> Html;                                      // <meta name="cascabel-cursor" content="EPOCH.SEQ">, for <head>
```

`link` compares, for every added island, each `Checked::procs()` entry with `router.procedures()` by name then hash, and each `chans()` entry with `router.channels()`. Start-up order: `Router::builder()` … `client_runtime::routes(builder).build()` → `islands.link(&router)` → build the state with the `Linked` → `start(router, state)`.

## 8. Crate `cascabel_forms` (`forms/`)

`db_schema` is read from an external checkout and never copied or edited: `forms/check-with-rattle.sh` takes `CASCABEL_DB` (default `$CASCABEL_ROOT`) and adds `db_schema=$CASCABEL_DB/schema/src/lib.rt,core,std` to its crate list. Plain modules `plan.rt`, `check.rt`, `island.rt` (the part the theorem is about); dialect module `glue.rs` (uses `cascabel`). If a plain root with a dialect module that names a dialect crate does not build, make the root `lib.rs` and say so.

### 8.1 Plan (plain, `#[total]`)

```rattle
pub const MAX_CLIENT_INT: i64 = 999999999999999;        // 15 digits: what `IsInt` accepts
#[derive(Clone, Copy)] pub enum FormMode { Create, Update }
#[derive(Clone, Copy)] pub enum Widget { Text, Number, Checkbox, Radio }
#[derive(Drop, Clone)] pub struct FormOptions { pub island: Name, pub mode: FormMode, pub fields: Vec<usize>, pub submit_label: Vec<u8> }
#[derive(Drop, Clone)] pub struct PlanField {
    pub index: usize, pub name: Name, pub widget: Widget, pub nullable: bool,
    pub min: i64, pub max: i64,          // Number: value bounds after clamping; Text: byte-length bounds; else 0
    pub options: Vec<Vec<u8>>,           // Radio: the enum names
}
#[derive(Clone, Copy)] pub enum FormError { NoFields, BadField, DuplicateField, Unsupported, NameTooLong, EmptyRange, TooLarge }
#[derive(Drop, Clone)] pub struct FormPlan { /* private: entity name, mode, fields, the entity's checks, closed, server_only */ }
pub fn plan(def: &EntityDef, options: FormOptions) -> Result<FormPlan, FormError>
impl FormPlan {
    pub fn fields(&self) -> &[PlanField];   pub fn mode(&self) -> FormMode;   pub fn island_name(&self) -> &Name
    pub fn field_indices(&self) -> Vec<usize>          // `allowed` for Changeset::cast_form
    pub fn closed_checks(&self) -> &[usize]            // entity checks whose fields are all in the form: compiled
    pub fn server_only_checks(&self) -> &[usize]       // the rest: the client says nothing about them
}
pub fn args_shape(plan: &FormPlan) -> Shape     // one field per PlanField, named as the entity field; Update adds `id: Int 1..=MAX_INT` first
pub fn result_shape() -> Shape                  // {id: Int 1..=MAX_INT}
pub fn proc_sig(plan: &FormPlan) -> ProcSig     // Write; name "<entity>_create" or "<entity>_update"
pub fn code_name(code: IssueCode) -> &'static [u8]        // snake_case: "too_long", "not_in_enum", "check_failed", …
pub fn message(code: IssueCode) -> &'static [u8]          // one English sentence per code; the SAME text client and server
```

Widgets: `Text` → `Text`; `Int`, `Ref` → `Number`; `Bool` → `Checkbox`; `Enum` → `Radio`. `Blob` and `Real` are `Unsupported` (they cannot be form fields). `NameTooLong`: a field name over 29 bytes (model fields are `f_NAME`/`e_NAME`, at most 32) or an entity name that makes the procedure name exceed 32. `EmptyRange`: an `Int` field whose `[min, max]` does not meet `±MAX_CLIENT_INT`. Argument shapes: `Text` → `Str{min(max_len, 65536)}`; `Number` → `Str{20}`; `Checkbox` → `Bool`; `Radio` → `Str{longest name}`. Numbers travel as **text**, so the server's own `parse_field` reads them and `i64` never meets a double.

### 8.2 The client check (exactly; the reference implementation and the compiled island must agree)

Per field, on its text `s` (the first matching row gives the issue; no row means the field is fine). "null" means the server will read `Null`.

| Field | Rule, in order | Mirrors |
|---|---|---|
| any nullable, `s` empty | fine (null) | `parse_field`: `""` in a nullable field is `Null` |
| `Number` (Int `[lo, hi]`, Ref `[1, ∞)`) | `s` empty → `required`; `!IsInt(s)` → `wrong_type`; `ToInt(s) < max(lo, −MAX_CLIENT_INT)` → `too_small`; `> min(hi, MAX_CLIENT_INT)` → `too_large` | `parse_int` then `field_issue` |
| `Text {min_len, max_len}` | `Utf8Len(s) < min_len` → `too_short`; `> min(max_len, 65536)` → `too_long` | byte lengths in `field_issue` |
| `Radio {names}` | `s` equals none of the names → `not_in_enum` | `field_issue` |
| `Checkbox` | always fine (sends `true`/`false`) | `parse_field` Bool |

Entity checks. Each closed `Check` compiles to a pair of Bool nodes `(t, f)`: "definitely true", "definitely false" (Kleene; unknown is neither). The client check holds iff `¬f`, as SQL CHECK does.

- Operand: `Int(k)` → known, value `k`; `Field(i)` → known iff field `i` is not null (and for `Number`, `IsInt`), value `ToInt(s_i)` or 0/1 for a checkbox; `Len(i)` → known iff not null, value `Utf8Len(s_i)`.
- `Cmp`: `t = known_l ∧ known_r ∧ (l op r)`, `f = known_l ∧ known_r ∧ ¬(l op r)`. `IsNull(i)`: `t = null_i`, `f = ¬null_i`. `And`: `t = ⋀ t_j`, `f = ⋁ f_j`. `Or`: `t = ⋁ t_j`, `f = ⋀ f_j`. `Not`: swap. Walk the `Check` with an explicit stack bounded by `MAX_CHECK_DEPTH`; a literal outside `±MAX_CLIENT_INT` makes the check server-only.
- A failing closed check shows `check_failed` on the base line.

```rattle
pub fn client_issue(plan: &FormPlan, k: usize, text: &[u8]) -> Option<IssueCode>     // the table, as a reference function
pub fn client_check_fails(plan: &FormPlan, check: usize, texts: &[Vec<u8>]) -> bool  // `f` of a closed check
pub fn client_accepts(plan: &FormPlan, texts: &[Vec<u8>]) -> bool                    // no field issue and no failing closed check
```

`texts[k]` is the text of plan field `k`; a checkbox is `true` or `false`.

### 8.3 The theorem to aim for (drafted in `forms/specs/Lib.antt`, stated in `proofs/Sound.antt`; not proved)

```antt
-- cast plan t : the values Changeset::cast_form produces for the form fields (parse_field per field)
client_sound :
  client_accepts plan t ≡ true →
    ((k : Fin (length plan.fields)) → Σ v. parse_field (field k) (t k) ≡ ok v × field_ok (field k) v ≡ true)
  × ((c : closed plan) → tri_holds (check_sem c (cast plan t)) ≡ true)

client_sound_full :     -- the form covers every field and every check is closed
  covers plan def → client_accepts plan t ≡ true → conforms_b def.fields def.checks (cast plan t) ≡ true

island_agrees :         -- the compiled island computes client_accepts: the Call fires iff it holds (and not busy)
  fires (step (island plan) (model_of t) submit) ≡ client_accepts plan t
```

Direction: **what the client accepts, the server's `conforms` accepts.** The converse is false on purpose. Where the two sides differ, and how the client is kept on the safe side:

| Where | Server | Client | Effect |
|---|---|---|---|
| Integer text | any `i64`, any number of digits | at most 15 digits, bounds cut to `±MAX_CLIENT_INT` | client may refuse what the server accepts (only for 16+ digit values); never the reverse |
| Text length | UTF-8 bytes | `Utf8Len`: exact for well-formed strings (§3.5); a lone surrogate is replaced at entry, so it counts and travels as U+FFFD | equal. `maxlength` (UTF-16 units) is set to the byte limit only as a typing aid: units ≤ bytes, so it never blocks a valid value |
| NULL | `""` in a nullable field is `Null`; a comparison with `Null` is unknown; unknown passes | the same rule; `(t, f)` pairs, hold iff `¬f` | equal, by construction of the pairs |
| Empty non-null text | `Text("")`, then `min_len` | same | equal |
| Checks touching a field outside the form | evaluated with the default (insert) or the stored row (update) | not compiled; listed in `server_only_checks` | outside the theorem; the server reports them into the same form |
| Uniques, references, store rules | at the database | nothing | not part of `conforms`; reported as issues or `Conflict` |
| Whitespace, case | no trimming anywhere | none | equal |
| Wire cap | `Str` capped at 65536 bytes | `too_long` at the cap | client and wire agree; a schema limit above the cap is tightened |

Trusted for `island_agrees` to mean anything in a browser: the existing agreement holes of `client/DESIGN.md` §5.1, plus `P.utf8len`, `P.isInt`, `P.toInt` and `JSON.stringify` on well-formed strings.

### 8.4 The island (`island.rt`, plain)

```rattle
pub fn island(plan: &FormPlan, sig: &ProcSig) -> Result<Checked, CheckError>
pub fn empty_model(plan: &FormPlan, c: &Checked) -> Option<Model>                       // Create: "" / false everywhere
pub fn model_from_texts(plan: &FormPlan, c: &Checked, id: i64, texts: &[Vec<u8>]) -> Option<Model>   // Update: texts from row_to_form
```

- Model, in this order: per plan field `f_NAME` (`Str`, or `Bool` for a checkbox) then `e_NAME` (`Str`, the server's message); then `id: Int` (Update only), `tried: Bool`, `busy: Bool`, `base: Str`, `saved: Int`.
- Messages: per field `in_NAME` (`MsgStr`; checkbox: `tg_NAME`, no payload, toggles); `submit`; `ok` (`MsgRec` of `result_shape()`); `failed` (`MsgErr`).
- `submit`: `tried = true`; `busy = valid ∨ busy`; every `e_NAME = ""`; `base = ""`; effect `call(sig, when = valid ∧ ¬busy, args, ok, failed)` where `valid` is the node for `client_accepts`.
- `ok`: `busy = false`; `saved = rec_int(ok, "id")`; Create: every `f_NAME` back to empty and `tried = false`.
- `failed`: `busy = false`; `e_NAME = err_issue(failed, NAME)`; `base = err_issue(failed, "")` if non-empty, else a fixed sentence chosen by `err_code` (forbidden, not found, conflict, "try again").
- View (uses only tags the core has: no `label`, `select`, `textarea`): `<form class="cascabel-form" on:submit=submit>`; per field `<div class="field"><span class="label">NAME</span>INPUT<span class="error" role="alert">ISSUE</span></div>`; then `<span class="error base" role="alert">{base}</span><button type="submit" disabled={busy}>{submit_label}</button><span class="saved" hidden={saved = 0}>Saved</span>`. `ISSUE` is the client message if `tried` and the field has an issue, else `e_NAME`.
- Inputs carry `name`, `aria-label` and: `Text` → `type="text"`, `value`, `maxlength`; `Number` → `type="text"`, `inputmode="numeric"` (not `type="number"`: it hides invalid text from the model); `Checkbox` → `type="checkbox"`, `checked`, click toggles; `Radio` → one `type="radio"` per name with `value` and `checked = (f = name)`, each wrapped in a `span` with its text. No `required`/`min`/`max` attributes: native validation would swallow the submit event before the island sees it.
- The check nodes are built once and shared by `valid` and the `ISSUE` texts. If the island exceeds `MAX_NODES`, `finish` reports `TooLarge`; `plan` pre-checks a rough budget (`FormError::TooLarge`).

### 8.5 Server glue (`glue.rs`, Rust dialect)

```rust
pub fn form_proc(plan: &FormPlan) -> WriteProc<Record, Record>;        // Procedure::write(name, codec::record(args_shape), codec::record(result_shape))
pub fn pairs(plan: &FormPlan, args: &Record) -> Vec<(String, String)>; // (entity field name, text); a checkbox gives "true"/"false"
pub fn update_id(plan: &FormPlan, args: &Record) -> i64;               // 0 for a Create plan
/// Changeset::for_insert (base None) or for_update, then cast_form(pairs, plan.field_indices()), then validate().
pub fn validate(def: &Arc<EntityDef>, plan: &FormPlan, args: &Record, base: Option<&Row>) -> Result<ValidRow, ProcError>;
pub fn issues_of(def: &EntityDef, issues: &[db_schema::Issue]) -> Vec<cascabel::Issue>;   // Field(i) → its name; Base → ""; code_name; message
pub fn issue(field: &str, code: IssueCode) -> ProcError;               // for what only the database knows: not_unique, missing_ref
pub fn saved(id: i64) -> Result<Record, ProcError>;                    // {id}; Internal above MAX_INT
```

A handler is three lines: `let row = validate(&app.def, &app.plan, &args, None)?;`, the app's own `db.transaction(..)` with its `DbError` mapped to `ProcError` (the mapping lives in the app: this crate depends on `db_schema` only), then `out.publish(..)?; saved(id)`. `validate` is the server's whole answer to "client checks are convenience": it re-runs everything through `Changeset`, and its issues land in the same `e_NAME`/`base` slots the client check uses.

## 9. Composition and demos

### 9.1 How the three compose

```
form island ──submit──▶ Call(entity_create, when = client_accepts) ──POST──▶ shape check ─▶ glue::validate (Changeset)
                                                                                 │ Ok(ValidRow)
     e_NAME / base ◀── 422 issues ◀───────────────────────────────── Err ◀───────┤
                                                                                 ▼
                                                       db.transaction(insert) ─▶ out.publish(&changed, ..) ─▶ Ok({id})
list island (every tab) ◀── c-changed ◀── hub ◀── flushed under the write lock ──┘
        └─ Reload(slot, GET /cards fragment)
```

One declaration each: the `EntityDef` (form, codec, validation, DDL), the `ProcSig` (route, call, hash), the `ChanSig` (publish, listen, hash). The list is server-rendered `Html`, so it is escaped by the same constructors as every page.

### 9.2 Stopwatch (`examples/stopwatch`, `client_runtime` lane)

- `save_lap`: `Procedure::write("save_lap", codec::int("elapsed_ms", 0, 31536000000), codec::int("count", 0, MAX_INT))`; the handler pushes onto `app.laps`, publishes `laps`, returns the count. `laps`: `Channel::new("laps", codec::int("count", 0, MAX_INT))`, `allow` always `Ok`.
- `examples::stopwatch_laps`: the existing island plus field `laps: Int` (6th field), messages `lap` (5), `lap_saved` (6, `MsgRec`), `lap_failed` (7, `MsgErr`), `lap_event` (8, `MsgRec`), `lap_resync` (9). `lap`: `call(save_lap, true, {elapsed_ms: elapsed}, lap_saved, lap_failed)`. `lap_saved`: `laps = rec count`. `lap_event`: `laps = rec count`, `reload(lap_list, /laps)`. `lap_resync`: `reload(lap_list, /laps)`. `listen(laps, true, lap_event, Some(lap_resync))`. View adds `<button on:click=lap>Lap</button><span class="laps">{show(laps)}</span><ol id="lap_list">slot</ol>`.
- `GET /laps` is a page route returning the `<li>` list (the runtime asks for it as a fragment). The home page's head includes `cursor_meta(cx)`.
- Two tabs: Lap in tab A; tab B's count and list change without any action in B.

### 9.3 Board (`examples/board`, `cascabel_forms` lane)

A small notes/tasks board persisted through cascabel-db. Schema (one entity, declared in the example): `card { title: Text 1..=80; body: Text 0..=500; lane: Enum[todo, doing, done] default todo; priority: Int 1..=5 default 3; urgent: Bool default 0; start_day: Int 0..=100000 nullable; due_day: Int 0..=100000 nullable }`, check `due_after_start: due_day >= start_day` (closed, three-valued: either day empty passes), unique on `title`.

- Backend: `db_sqlite::MemBackend` by default (pure `rattle build`); `BOARD_DB=path` selects SQLite through cascabel-db's link route (cut first). `db_runtime::Db` lives in the app state; reads use `db.read`, writes `db.transaction` (its retry on `Busy` is inside the handler, before anything is published).
- Procedures: `card_create` (schema-derived: `form_proc`), `card_move` (hand-written codec `{id: Int, lane: Str 8}` → `{}`; `NotFound`, and `Invalid` for a lane outside the enum), `card_delete` (`{id}` → `{}`).
- Channel `cards`: `{id: Int, change: Str 8}`. Every write publishes one event.
- Page `/`: the derived `card_form` island and a `card_list` island (a slot, `listen(cards)` → `reload(/cards)`, resync → the same reload). `GET /cards` renders three columns; each card has Move and Delete buttons that are tiny per-card forms posting to `post_pub` routes (so the board also works as classic posts), or, cut second, `card_move`/`card_delete` calls from a keyed island.
- A duplicate title comes back from the database as `Constraint(Unique)` → `glue::issue("title", NotUnique)` → shown under the title input.
- `--self-check` (no socket): every route, a create round trip through `router.handle`, each `ProcError`, a stale hash → 409, an event visible through `response.stream`.

## 10. Security notes

- **Every procedure and the event stream are public endpoints.** Anyone can POST any JSON with the right hash (it is printed in the island file). The framework guarantees only: same-origin for browsers, the shape and its bounds, and JSON limits. Authorisation is the handler's job (`ProcError::Forbidden`) and the channel's `allow`. Cascabel still has no cookies or sessions, so today `allow` can only read request headers; say so in any demo that pretends otherwise.
- **Client checks are convenience only.** The server never learns whether the client check ran. `glue::validate` re-validates everything; the theorem of §8.3 is about user experience (no surprising rejections), not security.
- **A channel event reaches every authorised listener of that channel.** There are no per-user topics. Put ids in events, not content the listener may not see; the listener refetches through a read handler that authorises it.
- **Replies and events are untrusted in the browser too**: each passes its compiled `dec` (declared fields only, bounds checked) before it reaches `update`. A `reload` puts server-built `Html` into a slot, the same trust as `refresh`; the CSP is unchanged (`script-src 'self'`, `connect-src` falls under `default-src 'self'`).
- **CSRF**: procedures need `Content-Type: application/json` and a custom header, so a cross-site form cannot send one, and the origin check runs for reads as well as writes.
- **Resource bounds**: 256 subscribers, 64 queued frames each, 4 KiB per event, 16 channels per stream, 256 KiB of arguments, 64 issues. An idle stream costs a thread (§6.5): the cap is the only defence against a client that opens streams, until the reactor.
- **Panics still abort the process.** Handlers and codecs must not panic on any input; `publish` and the codecs return errors instead. A procedure handler that indexes out of range is a remote kill switch, exactly as for any handler today.
- **Unproved plain Rattle has no bounds checks.** `wire.rt` and the forms' plain modules must use `.get`, `checked_*` and explicit length tests throughout, as `db_schema` does.
- Error text: `Issue.message` and `ProcError::Internal` reach logs; only `Issue` fields reach the client. No secrets in either.

## 11. Test conventions

- **Real Rattle, unproved**, per lane: `OUT=$CASCABEL_SCRATCH/next/<lane> ./check-with-rattle.sh` builds the lane's binaries with `rattle build --unproved` (compiler `$RATTLE_CHECKOUT/build/rattle`) and runs them; the last line is `<lane> check: all passed` or exit 1. A self-check binary prints `self-check: all passed (N checks)`. The rustc proxy script is optional; say which ran.
- **Hash vectors**: `client_expr`'s self-check asserts the three vectors of §2.3; `cascabel`'s asserts that `Procedure::write("save_lap", …).sig().hash()` is `7144cc62abb20877`.
- **Node differential** (`node`): `gen_traces` gains `stopwatch_laps` and `echo_form` traces whose steps include record and error arguments, a guarded call that fires and one that does not, and the `listens` column. New operator cases go through `prim_diff.js` (`Utf8Len` on ASCII, 2/3/4-byte text and U+FFFD; `IsInt`/`ToInt` on signs, leading zeros, 15 and 16 digits, empty, spaces).
- **Forms differential** (`forms/tests/`): for the board schema and a schema with every supported type, over generated texts (boundary lengths with multi-byte characters, every enum name and a near miss, integers at and beyond each bound, empties), compare four things: `client_accepts`; the derived island under `client_expr::step` (does the call fire); the compiled island under Node; and `Changeset::cast_form` + `validate`. Assert the implication of §8.3 on every case and print the count of cases where the client refused and the server accepted (expected: only the 16+ digit and cap rows).
- **Server**: `router.handle` tests for every row of §5.1 and §5.2; hub tests without sockets (replay window edges, epoch change, lag → resync, capacity, 8 publisher threads with a checked total order); a live test with `curl -N` and `test/es_shim.js` on the lane's port, server stopped by PID.
- **Two tabs, headless Chromium** (`client/runtime/test/two_tabs.sh`): start the Rattle-built `stopwatch`, launch `chrome-headless-shell --remote-debugging-port=0`, and drive two page targets from a Node script over the DevTools protocol (Node 24's global `WebSocket` and `fetch`; no extra packages; real time, polling with a deadline, not virtual time). Checks: tab A clicks Lap → A's count is 1; B's count and list reach 1 without input; kill and restart the server → both tabs resync and agree again; a tab loaded before a signature change gets one reload. If the DevTools route does not work on this host, fall back to one Chromium tab plus a Node `es_shim` listener and say so. The board gets the same script with a form submit and an invalid submit (client message, then a duplicate title for a server message).
- Honesty: a check that did not run is reported as not run. No theorem is claimed unless `antt` accepted it.

## 12. Non-goals

- Nested records, lists of records, optional fields, floats, binary data or files on the wire.
- Per-key or per-user topics, presence, client-to-server streams. (WebSockets were a non-goal here; they now carry the same event stream, §15, still server to client only.)
- Exactly-once delivery, ordering between concurrent calls, call cancellation, automatic retry, optimistic updates, offline queues.
- Sessions, cookies, login. Rate limiting.
- Multi-process fan-out, HTTP/2, more than six tabs per browser on one origin (the HTTP/1.1 connection limit; a shared worker would lift it).
- The epoll reactor (seam only, §6.5). Fault isolation for panicking handlers.
- `label`, `select` and `textarea` in forms (needs core tags), `Blob`/`Real` form fields, multi-entity forms, client checks for uniques or references.
- Proofs: everything here is drafted; the round aims at unproved builds, differential tests and stated theorems.

## 13. Order of work and what to cut

| Lane | Order | Cut first |
|---|---|---|
| `client_expr` | `wire.rt` (types, `Record::new`, text, hash + vectors) → stored-form additions → builder + `finish` rules → evaluator (`Rec*`, `Err*`, three operators, guarded call, `effects_json`, `active_listens`) → examples → spec twins | `Ints`/`Strs` record fields in replies; `echo_form`; specs beyond the three operators |
| `client_js` | new operator rows → `Rec*`/`Err*` reads → `procs`/`chans` with `dec` → call/reload effects → `listens` → traces → `Js.antt` prims and stated holes | list validators (`vInts`, `vStrs`); the AnTT additions |
| `client_runtime` | `P` additions + `enter` → `fake_server.js` → call effect + stale → reload → push manager → `Linked` + `cursor_meta` → stopwatch laps → two-tab test | reload coalescing; reconnect backoff (fixed 2 s); the DevTools driver (use the fallback) |
| `cascabel` | wire stub → `Codec`, `ProcError`, `record_from_json`, `proc_response` → registration + dispatch (§5.1) → `Hub` without sockets → `Outbox` + flush under the lock → `EventStream` + `sse::run` → events handshake → cursor on `Cx` | `post_pub`; `HubStats`; the byte cap on the ring (keep the count cap) |
| `cascabel_forms` | `plan` + shapes + `proc_sig` → reference `client_issue`/`client_accepts` → differential against `Changeset` → check compiler `(t, f)` → `island` → `glue.rs` → board → specs and theorem statements | SQLite backend; `Update` mode; `card_move`/`card_delete` as island calls; radio widgets (leave enums out of forms) |

## 14. Integration record (2026-12-18): what was built differs from the design here

The five lanes landed on branch `next`. Each lane also lists its own choices in its README
(`client/expr/README.md` "Choices and deviations", `client/js/README.md`, `client/runtime/README.md`
"This round", `server/README.md`, `forms/README.md`). The deviations that change an interface or a
promise of this document:

| Where | Design | As built | Why |
|---|---|---|---|
| §6.2 procedure storage | `Fn(&Cx, &S, &Record) -> Result<Record, ProcError>` | `Box<dyn Fn(&mut Cx, &Record, &RwLock<S>, &Arc<Hub>) -> Response>`; public method names and signatures unchanged | `dec` (step 6) must run before the lock (step 7), and a non-conforming result must become 500 after the flush |
| §5.3 heartbeat id | the hub head | the subscriber's "safe" cursor (raised at the end of every `publish_all`; a heartbeat only when its queue is empty) | the head could move a client's cursor past a frame still in its queue |
| §5.3 dead clients | noticed within one heartbeat | at the second heartbeat write | the first write after a peer closes still succeeds |
| §5.3 refusals | `event: stale` / `denied` | `retry: 2000` then `event: stale\|denied`, `data: 1`, no id, then close | |
| §5.1 unknown procedure | (not stated) | the router's generic 404 with a plain-text body, not `{"err":"not_found"}` | no route matches. **Open:** a page from an older deploy that calls a removed procedure gets `e: 5`, not a stale reload; a JSON 409 `stale` for unknown names under `/_cascabel/rpc/` would be better |
| §7.1 `_push` | the page manager | `Cascabel._push` is a factory `(actives, give, last) -> {sync, state, close}`; the page has one instance | lets Node drive it without a DOM |
| §7.3 `browser.sh` | `--dump-dom --virtual-time-budget` | a real-time DevTools driver (`test/two_tabs.js`, `MODE=replay`) | the open event stream stalls virtual time |
| §8.5 `form_proc(plan)` | one argument | `form_proc(plan, name: &'static str)`, panics if `name != proc_name(plan)` | Rattle's std has no `Box::leak`/`String::leak` to make a `&'static str` at run time |
| §8 contracts | `ensures` clauses | `DRAFTED CONTRACT, NOT CHECKED` doc comments in `forms/` | no Rattle-side bridge from `FormPlan`/`EntityDef` to the spec types yet, so real `ensures` would not resolve |
| §9.3 board | Create form; `card_move`/`card_delete` cut to classic forms; SQLite cut | **all restored at integration**: an Update form (`card_edit`, one instance per card, procedure `card_update`), a `card_actions` island per card calling `card_move`/`card_delete`; the classic `post_pub` move/delete routes were removed. SQLite through `examples/board/build-sqlite.sh` (`--feature board/sqlite`, the per-crate route with `link --image`); the default `./build.sh board` stays on `MemBackend` | the task asked for typed create/update/delete and a persisted board |
| §11 stubs | stubs only in scratch | `server/stub/` existed in the repo during the round; removed at integration together with `CLIENT_EXPR=stub` (server) and `SIBLINGS=stub` (forms) | |
| §11 forms specs | the db_schema spec from the checkout | `forms/check-specs.sh` reads `schema/specs/Lib.antt` from cascabel-db's **committed** `HEAD` (`DB_REV`) | another lane was editing that file in the working tree during integration |

Root scripts now cover everything: `./build.sh` builds 12 binaries (adds `server_check`,
`forms_check`, `board`, with cascabel-db's four crates and `cascabel_forms`; `cascabel` now depends
on `client_expr`); `./check-with-rattle.sh` runs every self-check and the Node differentials;
`./live-with-rattle.sh` runs the curl and two-tab Chromium checks of both demos.

## 15. WebSocket transport (2026-12-18, branch `websocket`)

The event stream of §5.3 can now also travel over a WebSocket (RFC 6455). Nothing about channels changed: the same `Channel<T>` declaration, the same `allow`, hub, cursor, replay ring and `resync` serve both transports, so an app declares a channel once and gets both.

**Why WebSocket at all, and why it is the default.** `EventSource` has no way to answer a ping, cannot carry a status code, and costs one of the six HTTP/1.1 connections a browser gives an origin. A WebSocket lets the server ping and notice a dead peer without waiting for a write to fail twice (§14, "dead clients"), and is what a later reactor (§6.5) would want anyway. SSE stays: it is the fallback, and the transport for clients that cannot speak WebSocket.

**Handshake.** `GET /_cascabel/events?ch=…&since=E.S` with `Upgrade: websocket`, `Connection: upgrade`, `Sec-WebSocket-Version: 13` and a key. The router runs the §5.3 handshake unchanged (origin → 403; hub full → 503, both *before* any upgrade) and then:

- version not 13 → `426 Upgrade Required` with `Sec-WebSocket-Version: 13`; key not 24 base64 characters decoding to 16 bytes → 400; `HEAD` is never upgraded;
- otherwise `101 Switching Protocols` with `Sec-WebSocket-Accept` from `cascabel_ws::accept_key`;
- stale or denied channels → 101, one text message (`event: stale\ndata: 1`), then close 1008.

**Server → client.** One text message per delivery, holding the SSE frame's text without its trailing blank line: `id: E.S\nevent: c-NAME\ndata: {…}`, and `resync`, `hb`, `stale`, `denied` likewise. The runtime parses both transports with one function. A ping goes out with every heartbeat, and also when the client has not been heard for `heartbeat_ms` (since its last bytes or the last ping, whichever is later), because a busy stream has no heartbeats. A client that sends nothing at all (not even a pong) for `ws_idle_ms` (default 45000, three heartbeats) is closed with 1001.

**Client → server: control frames only.** Procedures stay on POST (§5.1), with their origin check, hash and shape check. A complete data message from the client is closed with 1008. Frames are judged entirely by `cascabel_ws`: `parse_header` (client frames must be masked, reserved bits 0, minimal lengths, control frames final and ≤ 125 bytes, payload ≤ 4096), `unmask`, `Assembler::push` (continuations, interleaved control frames, UTF-8 for text, the message cap) and `parse_close` (close codes per §7.4). Its codes go back as the close code: 1002, 1007, 1009. A ping is answered with a pong carrying the same payload; a close is answered with a close (1000 when the client's close is empty or has a valid code; 1002 for an invalid code or a 1-byte payload; 1007 when the reason is not UTF-8) and the server then waits up to a second for the client to close the TCP connection.

**Layering.** `ws/` (`cascabel_ws`, plain Rattle, 739 lines, no IO) holds SHA-1, base64, the accept key, frame headers, masking, close codes, UTF-8 and reassembly, each public function `#[total]` with `ensures` against `ws/specs/Lib.antt`. `server/src/ws.rs` (Rust dialect, 254 lines) only moves bytes: it writes the head the router chose, sends frames, reads into a buffer, and calls the codec for every decision. The router decides everything about the request (`router::upgrade_of`, `stream_response`), as for SSE.

**Proved versus tested.** `bazel build //ws:cascabel_ws` passes: every contract of the codec is checked, including the functional ones (parsing is the inverse of encoding on well-formed headers and refuses everything else; unmasking matches the spec; a reassembled text message is UTF-8 and within the cap). SHA-1's digest is *not* specified, only its length; that, the RFC 6455 example key and the specs' faithfulness to the RFC rest on tests. The socket shell, the router's upgrade code and the runtime are Rust dialect or JavaScript and are tested only: 22 handshake checks in `server_check`, `server/scripts/ws_raw.js` (52 raw-socket checks: masking, fragmentation, ping/pong, close codes, bad UTF-8, oversized and unmasked frames, refusals, resume), `ws_live.js` (24 checks against the Rattle-built server, including restart and replay), and both two-tab Chromium tests asserting each tab uses a same-origin WebSocket and no CSP violation. See `ws/PROOF-STATUS.md`.

**Client runtime.** `Push` opens `new WebSocket(ws(s)://host/_cascabel/events?…&since=last)` when `WebSocket` exists, else `EventSource`. If the page's first two sockets never open (a proxy that strips upgrades), it falls back to `EventSource` for the life of the page; a socket that opened once and later drops does not count, so a server restart never downgrades. Reconnect: 2 s doubling to 60 s, with `since=last`. Budget: 450 lines (was 430).

**CSP.** The page policy gains `connect-src 'self'`. CSP3 lets `'self'` match `ws:`/`wss:` on the same host and port; Chromium was checked to allow the same-origin socket and refuse a `ws://localhost:PORT` one.

**Deviations from the task as first stated.**

| Asked | Built | Why |
|---|---|---|
| resume cursor as the client's first message | `since=` in the upgrade URL | the subscription is made atomically in the handshake, under the read lock, with the hash and `allow` checks; the cap is answered 503 before the upgrade. A first-message cursor would need a subscribe-later state and a second lock pass |
| (not stated) client data messages | closed with 1008 | nothing in the protocol needs them; procedures keep POST's checks |
| idle timeout | `ws_idle_ms`, default 45 s; `server_check --serve` uses three heartbeats | |

**Cost and limits.** Still one OS thread per subscriber, capped at `max_subscribers`: the thread waits on its subscription for at most 200 ms (`ws::POLL_MS`), then reads the socket with a 1 ms timeout. A delivery can therefore wait behind a read for about a millisecond, and an idle connection wakes five times a second. The reactor seam of §6.5 is unchanged: `ws::run`'s loop is the part a reactor replaces. No compression (`permessage-deflate`), no subprotocols, no `wss:` termination (put TLS in front), no client-to-server streams.

