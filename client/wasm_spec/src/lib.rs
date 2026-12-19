// Crate `wasm_spec`: the reference interpreter of the Wasm 1.0 subset of WASM-DESIGN.md §3.
//
// This is the EXECUTABLE TWIN of specs/Syntax.antt, Binary.antt, Valid.antt and Exec.antt,
// written clause for clause in the same order and under the same names (snake_case functions,
// CamelCase variants). It is a test oracle: it is run against V8 by test/node_diff.js and
// against the compiler's modules by client_wasm's tests. It is in the Rust dialect on purpose
// (the `.rs` extension selects it): overflow and bad indices panic here, where an unproved
// plain-Rattle build would read garbage, and an oracle must fail loudly.
//
// Knows nothing about Cascabel. Depends on `std` only.
//
// Where the twin necessarily differs from the AnTT text:
//   * Numbers are u32/u64 with wrapping arithmetic where the specs take ℕ modulo 2^32/2^64.
//   * `decode` returns a `DecodeError` saying why, where `decode` in AnTT returns `none`; the
//     accepted modules are the same.
//   * The machine keeps code as slices of the module (`&[Instr]`) where the AnTT keeps lists,
//     and the operand stack's top at the END of a `Vec` where the AnTT list has it first.
//   * `stuck` (no reduction rule applies) cannot happen in a validated module, and every
//     `Instance` holds a validated module, so it panics ("stuck: ...") instead of returning.
//   * The AnTT `wrong` outcome is `NoSuchExport` or `BadArguments` here; the trap kind is kept.

// ---------------------------------------------------------------------------
// Syntax (specs/Syntax.antt)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum ValType {
    I32,
    I64,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Rel32 {
    Eq,
    Ne,
    LtU,
    GtU,
    LeU,
    GeU,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Bin32 {
    Add,
    Sub,
    Mul,
    And,
    Or,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Rel64 {
    Eq,
    Ne,
    LtS,
    GtS,
    LeS,
    GeS,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Bin64 {
    Add,
    Sub,
    Mul,
    DivS,
    RemS,
}

#[derive(Clone, PartialEq, Debug)]
enum Instr {
    Unreachable,
    Block(Vec<Instr>),
    Loop(Vec<Instr>),
    If(Vec<Instr>, Vec<Instr>),
    Br(u32),
    BrIf(u32),
    Return,
    Call(u32),
    Drop,
    Select,
    LocalGet(u32),
    LocalSet(u32),
    LocalTee(u32),
    GlobalGet(u32),
    GlobalSet(u32),
    I32Load(u32),
    I64Load(u32),
    I32Load8U(u32),
    I32Store(u32),
    I64Store(u32),
    I32Store8(u32),
    I32Const(u32),
    I64Const(u64),
    I32Eqz,
    I32Rel(Rel32),
    I32Bin(Bin32),
    I64Eqz,
    I64Rel(Rel64),
    I64Bin(Bin64),
    I32WrapI64,
    I64ExtendI32U,
}

#[derive(Clone, PartialEq, Debug)]
struct FuncType {
    params: Vec<ValType>,
    results: Vec<ValType>,
}

#[derive(Clone, PartialEq, Debug)]
struct Func {
    type_: u32,
    locals: Vec<ValType>,
    body: Vec<Instr>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum ExportDesc {
    Func(u32),
    Memory,
}

/// A decoded module of the subset (specs/Syntax.antt `Module`).
#[derive(Clone, PartialEq, Debug)]
pub struct Module {
    types: Vec<FuncType>,
    funcs: Vec<Func>,
    pages: u32,
    globals: Vec<u32>,
    exports: Vec<(Vec<u8>, ExportDesc)>,
    datas: Vec<(u32, Vec<u8>)>,
}

impl Module {
    /// The memory's size in 64 KiB pages (min = max).
    pub fn pages(&self) -> u32 {
        self.pages
    }

    /// The exports in order: (name, is_function). A name that is not UTF-8 cannot occur
    /// (`decode` refuses it).
    pub fn exports(&self) -> Vec<(String, bool)> {
        let mut out = Vec::new();
        for (name, desc) in self.exports.iter() {
            let text = match String::from_utf8(name.clone()) {
                Ok(t) => t,
                Err(_) => panic!("export name not UTF-8 after decode"),
            };
            out.push((text, *desc != ExportDesc::Memory));
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Binary (specs/Binary.antt)
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq, Debug)]
pub enum DecodeError {
    BadHeader,
    Truncated,
    BadLeb,
    BadSection(u8),
    SectionOrder(u8),
    Unsupported(u8),
    BadType,
    Trailing,
}

type Read<'a, T> = Result<(T, &'a [u8]), DecodeError>;

// [§5.1.1 byte]
fn byte(bs: &[u8]) -> Read<'_, u8> {
    match bs.split_first() {
        None => Err(DecodeError::Truncated),
        Some((b, rest)) => Ok((*b, rest)),
    }
}

fn expect(want: u8, bs: &[u8], err: DecodeError) -> Read<'_, u8> {
    let (b, rest) = byte(bs)?;
    if b == want {
        Ok((b, rest))
    } else {
        Err(err)
    }
}

fn split(n: u32, bs: &[u8]) -> Result<(&[u8], &[u8]), DecodeError> {
    let n = n as usize;
    if n <= bs.len() {
        Ok((&bs[..n], &bs[n..]))
    } else {
        Err(DecodeError::Truncated)
    }
}

// [§5.2.2 uN]: at most k bytes, n bits.
fn uleb(k: u32, n: u32, bs: &[u8]) -> Read<'_, u64> {
    if k == 0 {
        return Err(DecodeError::BadLeb);
    }
    let (b, rest) = byte(bs)?;
    let b = b as u64;
    if b < 128 {
        if n >= 64 || b < (1u64 << n) {
            Ok((b, rest))
        } else {
            Err(DecodeError::BadLeb)
        }
    } else if n > 7 {
        let (m, rest) = uleb(k - 1, n - 7, rest)?;
        Ok((m * 128 + (b - 128), rest))
    } else {
        Err(DecodeError::BadLeb)
    }
}

// [§5.2.2 sN], as the unsigned representative modulo 2^w (w = 32 or 64).
fn sleb(w: u32, k: u32, n: u32, bs: &[u8]) -> Read<'_, u64> {
    if k == 0 {
        return Err(DecodeError::BadLeb);
    }
    let (b, rest) = byte(bs)?;
    let b = b as u64;
    let mask = if w == 64 { u64::MAX } else { (1u64 << w) - 1 };
    let half = 1u64 << (n - 1); // 2^(N-1), N ≤ 64
    if b < 64 {
        if b < half {
            Ok((b, rest))
        } else {
            Err(DecodeError::BadLeb)
        }
    } else if b < 128 {
        if 128u64.saturating_sub(half) <= b {
            Ok((b.wrapping_sub(128) & mask, rest))
        } else {
            Err(DecodeError::BadLeb)
        }
    } else if n > 7 {
        let (m, rest) = sleb(w, k - 1, n - 7, rest)?;
        Ok((m.wrapping_mul(128).wrapping_add(b - 128) & mask, rest))
    } else {
        Err(DecodeError::BadLeb)
    }
}

fn u32_(bs: &[u8]) -> Read<'_, u32> {
    let (v, rest) = uleb(5, 32, bs)?;
    Ok((v as u32, rest))
}

fn s32(bs: &[u8]) -> Read<'_, u32> {
    let (v, rest) = sleb(32, 5, 32, bs)?;
    Ok((v as u32, rest))
}

fn s64(bs: &[u8]) -> Read<'_, u64> {
    sleb(64, 10, 64, bs)
}

// `count n p`, `vec p` [§5.1.3 vec]
fn count<'a, T>(n: u32, p: fn(&'a [u8]) -> Read<'a, T>, bs: &'a [u8]) -> Read<'a, Vec<T>> {
    let mut out = Vec::new();
    let mut rest = bs;
    let mut i = 0;
    while i < n {
        let (a, r) = p(rest)?;
        out.push(a);
        rest = r;
        i += 1;
    }
    Ok((out, rest))
}

fn vec<'a, T>(p: fn(&'a [u8]) -> Read<'a, T>, bs: &'a [u8]) -> Read<'a, Vec<T>> {
    let (n, rest) = u32_(bs)?;
    count(n, p, rest)
}

fn whole<'a, T>(p: fn(&'a [u8]) -> Read<'a, T>, bs: &'a [u8]) -> Result<T, DecodeError> {
    let (a, rest) = p(bs)?;
    if rest.is_empty() {
        Ok(a)
    } else {
        Err(DecodeError::Trailing)
    }
}

// Names (§5.2.4): UTF-8 as Unicode Table 3-7 restricts it.
fn within(lo: u32, hi: u32, c: u32) -> bool {
    lo <= c && c <= hi
}

fn nth_or(n: usize, rest: &[u8]) -> u32 {
    if n < rest.len() {
        rest[n] as u32
    } else {
        256
    }
}

fn cont(i: usize, rest: &[u8]) -> bool {
    within(0x80, 0xBF, nth_or(i, rest))
}

fn utf8_extra(b: u32) -> usize {
    if b < 0x80 {
        0
    } else if b < 0xE0 {
        1
    } else if b < 0xF0 {
        2
    } else {
        3
    }
}

fn utf8_seq_ok(b: u32, rest: &[u8]) -> bool {
    b < 0x80
        || (within(0xC2, 0xDF, b) && cont(0, rest))
        || (b == 0xE0 && within(0xA0, 0xBF, nth_or(0, rest)) && cont(1, rest))
        || ((within(0xE1, 0xEC, b) || within(0xEE, 0xEF, b)) && cont(0, rest) && cont(1, rest))
        || (b == 0xED && within(0x80, 0x9F, nth_or(0, rest)) && cont(1, rest))
        || (b == 0xF0 && within(0x90, 0xBF, nth_or(0, rest)) && cont(1, rest) && cont(2, rest))
        || (within(0xF1, 0xF3, b) && cont(0, rest) && cont(1, rest) && cont(2, rest))
        || (b == 0xF4 && within(0x80, 0x8F, nth_or(0, rest)) && cont(1, rest) && cont(2, rest))
}

fn utf8(bs: &[u8]) -> bool {
    let mut i = 0;
    while i < bs.len() {
        let b = bs[i] as u32;
        let rest = &bs[i + 1..];
        if !utf8_seq_ok(b, rest) {
            return false;
        }
        i += 1 + utf8_extra(b);
    }
    true
}

fn name(bs: &[u8]) -> Read<'_, Vec<u8>> {
    let (n, rest) = vec(byte, bs)?;
    if utf8(&n) {
        Ok((n, rest))
    } else {
        Err(DecodeError::BadSection(7))
    }
}

// [§5.3.1 valtype]
fn valtype(bs: &[u8]) -> Read<'_, ValType> {
    let (b, rest) = byte(bs)?;
    if b == 0x7F {
        Ok((ValType::I32, rest))
    } else if b == 0x7E {
        Ok((ValType::I64, rest))
    } else {
        Err(DecodeError::BadType)
    }
}

// [§5.3.5 functype], at most one result
fn functype(bs: &[u8]) -> Read<'_, FuncType> {
    let (_, r1) = expect(0x60, bs, DecodeError::BadType)?;
    let (ps, r2) = vec(valtype, r1)?;
    let (rs, r3) = vec(valtype, r2)?;
    if rs.len() <= 1 {
        Ok((FuncType { params: ps, results: rs }, r3))
    } else {
        Err(DecodeError::BadType)
    }
}

// [§5.3.6 limits] 0x01 n m with n = m; [§5.3.7 memtype]
fn memtype(bs: &[u8]) -> Read<'_, u32> {
    let (_, r1) = expect(0x01, bs, DecodeError::BadSection(5))?;
    let (lo, r2) = u32_(r1)?;
    let (hi, r3) = u32_(r2)?;
    if lo == hi {
        Ok((lo, r3))
    } else {
        Err(DecodeError::BadSection(5))
    }
}

// The instructions without immediates, by opcode.
fn plain(op: u8) -> Option<Instr> {
    match op {
        0x00 => Some(Instr::Unreachable),
        0x0F => Some(Instr::Return),
        0x1A => Some(Instr::Drop),
        0x1B => Some(Instr::Select),
        0x45 => Some(Instr::I32Eqz),
        0x46 => Some(Instr::I32Rel(Rel32::Eq)),
        0x47 => Some(Instr::I32Rel(Rel32::Ne)),
        0x49 => Some(Instr::I32Rel(Rel32::LtU)),
        0x4B => Some(Instr::I32Rel(Rel32::GtU)),
        0x4D => Some(Instr::I32Rel(Rel32::LeU)),
        0x4F => Some(Instr::I32Rel(Rel32::GeU)),
        0x50 => Some(Instr::I64Eqz),
        0x51 => Some(Instr::I64Rel(Rel64::Eq)),
        0x52 => Some(Instr::I64Rel(Rel64::Ne)),
        0x53 => Some(Instr::I64Rel(Rel64::LtS)),
        0x55 => Some(Instr::I64Rel(Rel64::GtS)),
        0x57 => Some(Instr::I64Rel(Rel64::LeS)),
        0x59 => Some(Instr::I64Rel(Rel64::GeS)),
        0x6A => Some(Instr::I32Bin(Bin32::Add)),
        0x6B => Some(Instr::I32Bin(Bin32::Sub)),
        0x6C => Some(Instr::I32Bin(Bin32::Mul)),
        0x71 => Some(Instr::I32Bin(Bin32::And)),
        0x72 => Some(Instr::I32Bin(Bin32::Or)),
        0x7C => Some(Instr::I64Bin(Bin64::Add)),
        0x7D => Some(Instr::I64Bin(Bin64::Sub)),
        0x7E => Some(Instr::I64Bin(Bin64::Mul)),
        0x7F => Some(Instr::I64Bin(Bin64::DivS)),
        0x81 => Some(Instr::I64Bin(Bin64::RemS)),
        0xA7 => Some(Instr::I32WrapI64),
        0xAD => Some(Instr::I64ExtendI32U),
        _ => None,
    }
}

// The instructions with one u32 immediate.
fn indexed(op: u8) -> Option<fn(u32) -> Instr> {
    match op {
        0x0C => Some(Instr::Br),
        0x0D => Some(Instr::BrIf),
        0x10 => Some(Instr::Call),
        0x20 => Some(Instr::LocalGet),
        0x21 => Some(Instr::LocalSet),
        0x22 => Some(Instr::LocalTee),
        0x23 => Some(Instr::GlobalGet),
        0x24 => Some(Instr::GlobalSet),
        _ => None,
    }
}

// The memory instructions, followed by memarg.
fn memop(op: u8) -> Option<fn(u32) -> Instr> {
    match op {
        0x28 => Some(Instr::I32Load),
        0x29 => Some(Instr::I64Load),
        0x2D => Some(Instr::I32Load8U),
        0x36 => Some(Instr::I32Store),
        0x37 => Some(Instr::I64Store),
        0x3A => Some(Instr::I32Store8),
        _ => None,
    }
}

// [§5.4.4 memarg] with align = 0; gives the offset.
fn memarg(op: u8, bs: &[u8]) -> Read<'_, u32> {
    let (a, r1) = u32_(bs)?;
    if a == 0 {
        u32_(r1)
    } else {
        Err(DecodeError::Unsupported(op))
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Stop {
    AtEnd,
    AtElse,
}

// `instr` and `instrs` (the AnTT pair is mutual on fuel; Rust recursion is bounded by the
// bytes, as the fuel is).
fn instr(op: u8, bs: &[u8]) -> Read<'_, Instr> {
    if op == 0x02 || op == 0x03 || op == 0x04 {
        let (_, r1) = expect(0x40, bs, DecodeError::Unsupported(op))?;
        let ((body, stop), r2) = instrs(r1)?;
        if op == 0x02 {
            if stop == Stop::AtEnd {
                return Ok((Instr::Block(body), r2));
            }
            return Err(DecodeError::Unsupported(0x05));
        }
        if op == 0x03 {
            if stop == Stop::AtEnd {
                return Ok((Instr::Loop(body), r2));
            }
            return Err(DecodeError::Unsupported(0x05));
        }
        if stop == Stop::AtEnd {
            return Ok((Instr::If(body, Vec::new()), r2));
        }
        let ((els, stop2), r3) = instrs(r2)?;
        if stop2 == Stop::AtEnd {
            return Ok((Instr::If(body, els), r3));
        }
        return Err(DecodeError::Unsupported(0x05));
    }
    if op == 0x41 {
        let (n, rest) = s32(bs)?;
        return Ok((Instr::I32Const(n), rest));
    }
    if op == 0x42 {
        let (n, rest) = s64(bs)?;
        return Ok((Instr::I64Const(n), rest));
    }
    if let Some(i) = plain(op) {
        return Ok((i, bs));
    }
    if let Some(k) = indexed(op) {
        let (x, rest) = u32_(bs)?;
        return Ok((k(x), rest));
    }
    if let Some(k) = memop(op) {
        let (o, rest) = memarg(op, bs)?;
        return Ok((k(o), rest));
    }
    Err(DecodeError::Unsupported(op))
}

fn instrs(bs: &[u8]) -> Read<'_, (Vec<Instr>, Stop)> {
    let mut out = Vec::new();
    let mut rest = bs;
    loop {
        let (op, r1) = byte(rest)?;
        if op == 0x0B {
            return Ok(((out, Stop::AtEnd), r1));
        }
        if op == 0x05 {
            return Ok(((out, Stop::AtElse), r1));
        }
        let (i, r2) = instr(op, r1)?;
        out.push(i);
        rest = r2;
    }
}

// [§5.4.6 expr], a function body
fn expr(bs: &[u8]) -> Read<'_, Vec<Instr>> {
    let ((body, stop), rest) = instrs(bs)?;
    if stop == Stop::AtEnd {
        Ok((body, rest))
    } else {
        Err(DecodeError::Unsupported(0x05))
    }
}

fn typesec(bs: &[u8]) -> Read<'_, Vec<FuncType>> {
    vec(functype, bs)
}

fn funcsec(bs: &[u8]) -> Read<'_, Vec<u32>> {
    vec(u32_, bs)
}

// exactly one memory
fn memsec(bs: &[u8]) -> Read<'_, u32> {
    let (n, rest) = u32_(bs)?;
    if n == 1 {
        memtype(rest)
    } else {
        Err(DecodeError::BadSection(5))
    }
}

// mut i32 globals with an i32.const initialiser
fn global(bs: &[u8]) -> Read<'_, u32> {
    let (_, r1) = expect(0x7F, bs, DecodeError::BadSection(6))?;
    let (_, r2) = expect(0x01, r1, DecodeError::BadSection(6))?;
    let (_, r3) = expect(0x41, r2, DecodeError::BadSection(6))?;
    let (n, r4) = s32(r3)?;
    let (_, r5) = expect(0x0B, r4, DecodeError::BadSection(6))?;
    Ok((n, r5))
}

fn globalsec(bs: &[u8]) -> Read<'_, Vec<u32>> {
    vec(global, bs)
}

fn exportdesc(bs: &[u8]) -> Read<'_, ExportDesc> {
    let (b, rest) = byte(bs)?;
    if b == 0x00 {
        let (x, r) = u32_(rest)?;
        Ok((ExportDesc::Func(x), r))
    } else if b == 0x02 {
        let (x, r) = u32_(rest)?;
        if x == 0 {
            Ok((ExportDesc::Memory, r))
        } else {
            Err(DecodeError::BadSection(7))
        }
    } else {
        Err(DecodeError::BadSection(7))
    }
}

fn export(bs: &[u8]) -> Read<'_, (Vec<u8>, ExportDesc)> {
    let (n, r1) = name(bs)?;
    let (d, r2) = exportdesc(r1)?;
    Ok(((n, d), r2))
}

fn exportsec(bs: &[u8]) -> Read<'_, Vec<(Vec<u8>, ExportDesc)>> {
    vec(export, bs)
}

fn local_group(bs: &[u8]) -> Read<'_, (u32, ValType)> {
    let (n, r1) = u32_(bs)?;
    let (t, r2) = valtype(r1)?;
    Ok(((n, t), r2))
}

fn local_count(gs: &[(u32, ValType)]) -> u64 {
    let mut total = 0u64;
    for g in gs.iter() {
        total += g.0 as u64;
    }
    total
}

fn expand(gs: &[(u32, ValType)]) -> Vec<ValType> {
    let mut out = Vec::new();
    for g in gs.iter() {
        let mut i = 0;
        while i < g.0 {
            out.push(g.1);
            i += 1;
        }
    }
    out
}

const MAX_LOCALS: u64 = 50000;

fn code_func(bs: &[u8]) -> Read<'_, (Vec<ValType>, Vec<Instr>)> {
    let (gs, r1) = vec(local_group, bs)?;
    if local_count(&gs) <= MAX_LOCALS {
        let (body, r2) = expr(r1)?;
        Ok(((expand(&gs), body), r2))
    } else {
        Err(DecodeError::BadSection(10))
    }
}

fn code(bs: &[u8]) -> Read<'_, (Vec<ValType>, Vec<Instr>)> {
    let (size, r1) = u32_(bs)?;
    let (content, rest) = split(size, r1)?;
    let c = whole(code_func, content)?;
    Ok((c, rest))
}

fn codesec(bs: &[u8]) -> Read<'_, Vec<(Vec<ValType>, Vec<Instr>)>> {
    vec(code, bs)
}

fn data_seg(bs: &[u8]) -> Read<'_, (u32, Vec<u8>)> {
    let (x, r1) = u32_(bs)?;
    if x != 0 {
        return Err(DecodeError::BadSection(11));
    }
    let (_, r2) = expect(0x41, r1, DecodeError::BadSection(11))?;
    let (off, r3) = s32(r2)?;
    let (_, r4) = expect(0x0B, r3, DecodeError::BadSection(11))?;
    let (b, r5) = vec(byte, r4)?;
    Ok(((off, b), r5))
}

fn datasec(bs: &[u8]) -> Read<'_, Vec<(u32, Vec<u8>)>> {
    vec(data_seg, bs)
}

// [§5.5.2] (id, content) pairs
fn sections(bs: &[u8]) -> Result<Vec<(u8, &[u8])>, DecodeError> {
    let mut out = Vec::new();
    let mut rest = bs;
    while !rest.is_empty() {
        let (id, r1) = byte(rest)?;
        let (size, r2) = u32_(r1)?;
        let (content, r3) = split(size, r2)?;
        out.push((id, content));
        rest = r3;
    }
    Ok(out)
}

fn known_id(id: u8) -> bool {
    id == 1 || id == 3 || id == 5 || id == 6 || id == 7 || id == 10 || id == 11
}

fn in_order(ss: &[(u8, &[u8])]) -> Result<(), DecodeError> {
    let mut prev = 0u8;
    for s in ss.iter() {
        if !known_id(s.0) {
            if s.0 <= 12 {
                return Err(DecodeError::Unsupported(s.0));
            }
            return Err(DecodeError::BadSection(s.0));
        }
        if s.0 <= prev {
            return Err(DecodeError::SectionOrder(s.0));
        }
        prev = s.0;
    }
    Ok(())
}

fn find_section<'a>(id: u8, ss: &[(u8, &'a [u8])]) -> Option<&'a [u8]> {
    for s in ss.iter() {
        if s.0 == id {
            return Some(s.1);
        }
    }
    None
}

fn optional<'a, T>(id: u8, p: fn(&'a [u8]) -> Read<'a, Vec<T>>, ss: &[(u8, &'a [u8])]) -> Result<Vec<T>, DecodeError> {
    match find_section(id, ss) {
        None => Ok(Vec::new()),
        Some(c) => whole(p, c),
    }
}

fn zip_funcs(ts: Vec<u32>, cs: Vec<(Vec<ValType>, Vec<Instr>)>) -> Result<Vec<Func>, DecodeError> {
    if ts.len() != cs.len() {
        return Err(DecodeError::BadSection(10));
    }
    let mut out = Vec::new();
    let mut i = 0;
    for c in cs.into_iter() {
        out.push(Func { type_: ts[i], locals: c.0, body: c.1 });
        i += 1;
    }
    Ok(out)
}

const MAGIC: [u8; 8] = [0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];

fn module_of(ss: &[(u8, &[u8])]) -> Result<Module, DecodeError> {
    let types = optional(1, typesec, ss)?;
    let fidx = optional(3, funcsec, ss)?;
    let memc = match find_section(5, ss) {
        None => return Err(DecodeError::BadSection(5)),
        Some(c) => c,
    };
    let pages = whole(memsec, memc)?;
    let globals = optional(6, globalsec, ss)?;
    let exports = optional(7, exportsec, ss)?;
    let codes = optional(10, codesec, ss)?;
    let datas = optional(11, datasec, ss)?;
    let funcs = zip_funcs(fidx, codes)?;
    Ok(Module { types, funcs, pages, globals, exports, datas })
}

/// Decodes exactly the subset of WASM-DESIGN.md §3 (specs/Binary.antt `decode`); anything
/// else is an error.
pub fn decode(bytes: &[u8]) -> Result<Module, DecodeError> {
    if bytes.len() < 8 || bytes[..8] != MAGIC[..] {
        return Err(DecodeError::BadHeader);
    }
    let ss = sections(&bytes[8..])?;
    in_order(&ss)?;
    module_of(&ss)
}

// ---------------------------------------------------------------------------
// Valid (specs/Valid.antt)
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq, Debug)]
pub enum ValidateError {
    BadIndex,
    TypeMismatch { func: u32 },
    BadMemory,
    BadGlobal,
    BadExport,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Opd {
    Known(ValType),
    Unknown,
}

#[derive(Clone, PartialEq, Debug)]
struct St {
    opds: Vec<Opd>, // top at the end
    dead: bool,
}

fn st0() -> St {
    St { opds: Vec::new(), dead: false }
}

// What went wrong inside a function: an index out of range or a type error.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Bad {
    Index,
    Type,
}

fn push_t(t: ValType, st: &mut St) {
    st.opds.push(Opd::Known(t));
}

fn pop_any(st: &mut St) -> Result<Opd, Bad> {
    match st.opds.pop() {
        Some(o) => Ok(o),
        None => {
            if st.dead {
                Ok(Opd::Unknown)
            } else {
                Err(Bad::Type)
            }
        }
    }
}

fn matches(t: ValType, o: Opd) -> bool {
    match o {
        Opd::Known(u) => t == u,
        Opd::Unknown => true,
    }
}

fn pop_t(t: ValType, st: &mut St) -> Result<(), Bad> {
    let o = pop_any(st)?;
    if matches(t, o) {
        Ok(())
    } else {
        Err(Bad::Type)
    }
}

// the last type first
fn pop_ts(ts: &[ValType], st: &mut St) -> Result<(), Bad> {
    let mut i = ts.len();
    while i > 0 {
        i -= 1;
        pop_t(ts[i], st)?;
    }
    Ok(())
}

fn push_ts(ts: &[ValType], st: &mut St) {
    for t in ts.iter() {
        push_t(*t, st);
    }
}

fn kill(st: &mut St) {
    st.opds.clear();
    st.dead = true;
}

fn ends_with(ts: &[ValType], mut st: St) -> bool {
    match pop_ts(ts, &mut st) {
        Err(_) => false,
        Ok(()) => st.opds.is_empty(),
    }
}

struct Ctx<'a> {
    types: &'a [FuncType],
    funcs: &'a [FuncType],
    nglobals: u32,
    locals: Vec<ValType>,
    labels: Vec<Vec<ValType>>, // innermost LAST (the AnTT list has it first)
    ret: Vec<ValType>,
}

fn label(c: &Ctx, l: u32) -> Result<Vec<ValType>, Bad> {
    let l = l as usize;
    if l < c.labels.len() {
        Ok(c.labels[c.labels.len() - 1 - l].clone())
    } else {
        Err(Bad::Index)
    }
}

fn unop(a: ValType, r: ValType, st: &mut St) -> Result<(), Bad> {
    pop_t(a, st)?;
    push_t(r, st);
    Ok(())
}

fn binop(a: ValType, r: ValType, st: &mut St) -> Result<(), Bad> {
    pop_t(a, st)?;
    pop_t(a, st)?;
    push_t(r, st);
    Ok(())
}

fn pick(a: Opd, b: Opd) -> Result<Opd, Bad> {
    match (a, b) {
        (Opd::Unknown, o) => Ok(o),
        (Opd::Known(t), Opd::Unknown) => Ok(Opd::Known(t)),
        (Opd::Known(t), Opd::Known(u)) => {
            if t == u {
                Ok(Opd::Known(t))
            } else {
                Err(Bad::Type)
            }
        }
    }
}

fn local(c: &Ctx, x: u32) -> Result<ValType, Bad> {
    let x = x as usize;
    if x < c.locals.len() {
        Ok(c.locals[x])
    } else {
        Err(Bad::Index)
    }
}

// A block's body under one more label of arity 0, from and to the empty stack.
fn closes(c: &mut Ctx, body: &[Instr]) -> Result<bool, Bad> {
    c.labels.push(Vec::new());
    let mut st = st0();
    let r = check_seq(c, body, &mut st);
    c.labels.pop();
    r?;
    Ok(ends_with(&[], st))
}

fn check(c: &mut Ctx, i: &Instr, st: &mut St) -> Result<(), Bad> {
    match i {
        Instr::Block(b) | Instr::Loop(b) => {
            if closes(c, b)? {
                Ok(())
            } else {
                Err(Bad::Type)
            }
        }
        Instr::If(a, b) => {
            pop_t(ValType::I32, st)?;
            if closes(c, a)? && closes(c, b)? {
                Ok(())
            } else {
                Err(Bad::Type)
            }
        }
        Instr::Unreachable => {
            kill(st);
            Ok(())
        }
        Instr::Br(l) => {
            let ts = label(c, *l)?;
            pop_ts(&ts, st)?;
            kill(st);
            Ok(())
        }
        Instr::BrIf(l) => {
            let ts = label(c, *l)?;
            pop_t(ValType::I32, st)?;
            pop_ts(&ts, st)?;
            push_ts(&ts, st);
            Ok(())
        }
        Instr::Return => {
            let ts = c.ret.clone();
            pop_ts(&ts, st)?;
            kill(st);
            Ok(())
        }
        Instr::Call(x) => {
            let x = *x as usize;
            if x >= c.funcs.len() {
                return Err(Bad::Index);
            }
            let ft = c.funcs[x].clone();
            pop_ts(&ft.params, st)?;
            push_ts(&ft.results, st);
            Ok(())
        }
        Instr::Drop => {
            pop_any(st)?;
            Ok(())
        }
        Instr::Select => {
            pop_t(ValType::I32, st)?;
            let p1 = pop_any(st)?;
            let p2 = pop_any(st)?;
            let o = pick(p1, p2)?;
            st.opds.push(o);
            Ok(())
        }
        Instr::LocalGet(x) => {
            let t = local(c, *x)?;
            push_t(t, st);
            Ok(())
        }
        Instr::LocalSet(x) => {
            let t = local(c, *x)?;
            pop_t(t, st)
        }
        Instr::LocalTee(x) => {
            let t = local(c, *x)?;
            unop(t, t, st)
        }
        Instr::GlobalGet(x) => {
            if *x < c.nglobals {
                push_t(ValType::I32, st);
                Ok(())
            } else {
                Err(Bad::Index)
            }
        }
        Instr::GlobalSet(x) => {
            if *x < c.nglobals {
                pop_t(ValType::I32, st)
            } else {
                Err(Bad::Index)
            }
        }
        // offsets are u32 here, so `below 32 off` always holds
        Instr::I32Load(_) | Instr::I32Load8U(_) => unop(ValType::I32, ValType::I32, st),
        Instr::I64Load(_) => unop(ValType::I32, ValType::I64, st),
        Instr::I32Store(_) | Instr::I32Store8(_) => {
            pop_t(ValType::I32, st)?;
            pop_t(ValType::I32, st)
        }
        Instr::I64Store(_) => {
            pop_t(ValType::I64, st)?;
            pop_t(ValType::I32, st)
        }
        Instr::I32Const(_) => {
            push_t(ValType::I32, st);
            Ok(())
        }
        Instr::I64Const(_) => {
            push_t(ValType::I64, st);
            Ok(())
        }
        Instr::I32Eqz => unop(ValType::I32, ValType::I32, st),
        Instr::I32Rel(_) | Instr::I32Bin(_) => binop(ValType::I32, ValType::I32, st),
        Instr::I64Eqz => unop(ValType::I64, ValType::I32, st),
        Instr::I64Rel(_) => binop(ValType::I64, ValType::I32, st),
        Instr::I64Bin(_) => binop(ValType::I64, ValType::I64, st),
        Instr::I32WrapI64 => unop(ValType::I64, ValType::I32, st),
        Instr::I64ExtendI32U => unop(ValType::I32, ValType::I64, st),
    }
}

fn check_seq(c: &mut Ctx, is: &[Instr], st: &mut St) -> Result<(), Bad> {
    for i in is.iter() {
        check(c, i, st)?;
    }
    Ok(())
}

fn func_types(ts: &[FuncType], fs: &[Func]) -> Result<Vec<FuncType>, ValidateError> {
    let mut out = Vec::new();
    for f in fs.iter() {
        let t = f.type_ as usize;
        if t >= ts.len() {
            return Err(ValidateError::BadIndex);
        }
        out.push(ts[t].clone());
    }
    Ok(out)
}

fn func_ok(ts: &[FuncType], fts: &[FuncType], ng: u32, index: u32, f: &Func) -> Result<(), ValidateError> {
    let ft = &ts[f.type_ as usize];
    let mut locals = ft.params.clone();
    for t in f.locals.iter() {
        locals.push(*t);
    }
    let mut c = Ctx { types: ts, funcs: fts, nglobals: ng, locals, labels: vec![ft.results.clone()], ret: ft.results.clone() };
    let _ = c.types;
    let mut st = st0();
    match check_seq(&mut c, &f.body, &mut st) {
        Err(Bad::Index) => Err(ValidateError::BadIndex),
        Err(Bad::Type) => Err(ValidateError::TypeMismatch { func: index }),
        Ok(()) => {
            if ends_with(&ft.results, st) {
                Ok(())
            } else {
                Err(ValidateError::TypeMismatch { func: index })
            }
        }
    }
}

/// Validates per WASM-DESIGN.md §3.4 (specs/Valid.antt `valid`).
pub fn validate(module: &Module) -> Result<(), ValidateError> {
    let fts = func_types(&module.types, &module.funcs)?;
    for t in module.types.iter() {
        if t.results.len() > 1 {
            return Err(ValidateError::BadIndex);
        }
    }
    if module.pages > 65536 {
        return Err(ValidateError::BadMemory);
    }
    // globals_ok and datas_ok: u32 values are always below 2^32.
    let nfuncs = module.funcs.len();
    let mut i = 0;
    while i < module.exports.len() {
        let (n, d) = &module.exports[i];
        if let ExportDesc::Func(x) = d {
            if (*x as usize) >= nfuncs {
                return Err(ValidateError::BadExport);
            }
        }
        let mut j = i + 1;
        while j < module.exports.len() {
            if module.exports[j].0 == *n {
                return Err(ValidateError::BadExport);
            }
            j += 1;
        }
        i += 1;
    }
    let mut index = 0u32;
    for f in module.funcs.iter() {
        func_ok(&module.types, &fts, module.globals.len() as u32, index, f)?;
        index += 1;
    }
    // `BadGlobal`: globals_ok holds for every decoded module (u32 initial values, all `mut
    // i32`), so this twin of Valid.antt never returns it; it is kept for §9.1's API.
    Ok(())
}

// ---------------------------------------------------------------------------
// Exec (specs/Exec.antt)
// ---------------------------------------------------------------------------

/// A value: the unsigned representative of an i32 or i64.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Val {
    I32(u32),
    I64(u64),
}

#[derive(Clone, PartialEq, Debug)]
pub enum InstantiateError {
    Invalid(ValidateError),
    DataOutOfRange,
}

/// Why a call trapped (the AnTT `trap` keeps only the store).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Trap {
    Unreachable,
    OutOfBounds,
    DivideByZero,
    Overflow,
}

/// How a call ended (specs/Exec.antt `Outcome`: `returns` / `traps` / `diverges` / `wrong`).
#[derive(Clone, PartialEq, Debug)]
pub enum Outcome {
    Returned(Vec<Val>),
    Trapped(Trap),
    OutOfFuel,
    NoSuchExport,
    BadArguments,
}

// [§4.3.2] on u32/u64 (the AnTT's ℕ modulo 2^32/2^64)
fn bool32(b: bool) -> u32 {
    if b {
        1
    } else {
        0
    }
}

fn rel32(r: Rel32, a: u32, b: u32) -> bool {
    match r {
        Rel32::Eq => a == b,
        Rel32::Ne => a != b,
        Rel32::LtU => a < b,
        Rel32::GtU => b < a,
        Rel32::LeU => a <= b,
        Rel32::GeU => b <= a,
    }
}

fn bin32(o: Bin32, a: u32, b: u32) -> u32 {
    match o {
        Bin32::Add => a.wrapping_add(b),
        Bin32::Sub => a.wrapping_sub(b),
        Bin32::Mul => a.wrapping_mul(b),
        Bin32::And => a & b,
        Bin32::Or => a | b,
    }
}

const HALF64: u64 = 1u64 << 63;

fn flip64(a: u64) -> u64 {
    a.wrapping_add(HALF64)
}

fn neg64(a: u64) -> u64 {
    a.wrapping_neg()
}

fn is_neg64(a: u64) -> bool {
    HALF64 <= a
}

fn mag64(a: u64) -> u64 {
    if is_neg64(a) {
        a.wrapping_neg()
    } else {
        a
    }
}

fn rel64(r: Rel64, a: u64, b: u64) -> bool {
    match r {
        Rel64::Eq => a == b,
        Rel64::Ne => a != b,
        Rel64::LtS => flip64(a) < flip64(b),
        Rel64::GtS => flip64(b) < flip64(a),
        Rel64::LeS => flip64(a) <= flip64(b),
        Rel64::GeS => flip64(b) <= flip64(a),
    }
}

fn idiv_s(a: u64, b: u64) -> Result<u64, Trap> {
    if b == 0 {
        return Err(Trap::DivideByZero);
    }
    if a == HALF64 && b == u64::MAX {
        return Err(Trap::Overflow);
    }
    let q = mag64(a) / mag64(b);
    if is_neg64(a) != is_neg64(b) {
        Ok(neg64(q))
    } else {
        Ok(q)
    }
}

fn irem_s(a: u64, b: u64) -> Result<u64, Trap> {
    if b == 0 {
        return Err(Trap::DivideByZero);
    }
    let r = mag64(a) % mag64(b);
    if is_neg64(a) {
        Ok(neg64(r))
    } else {
        Ok(r)
    }
}

fn bin64(o: Bin64, a: u64, b: u64) -> Result<u64, Trap> {
    match o {
        Bin64::Add => Ok(a.wrapping_add(b)),
        Bin64::Sub => Ok(a.wrapping_sub(b)),
        Bin64::Mul => Ok(a.wrapping_mul(b)),
        Bin64::DivS => idiv_s(a, b),
        Bin64::RemS => irem_s(a, b),
    }
}

// Memory: little-endian, out of range is a trap (nothing written).
fn read_bytes(at: u64, n: u64, mem: &[u8]) -> Option<&[u8]> {
    if at + n <= mem.len() as u64 {
        Some(&mem[at as usize..(at + n) as usize])
    } else {
        None
    }
}

fn write_bytes(at: u64, bs: &[u8], mem: &mut [u8]) -> bool {
    if at + bs.len() as u64 <= mem.len() as u64 {
        let mut i = 0;
        while i < bs.len() {
            mem[at as usize + i] = bs[i];
            i += 1;
        }
        true
    } else {
        false
    }
}

fn le_value(bs: &[u8]) -> u64 {
    let mut v = 0u64;
    let mut i = bs.len();
    while i > 0 {
        i -= 1;
        v = v * 256 + bs[i] as u64;
    }
    v
}

fn le_bytes(n: usize, v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    let mut x = v;
    let mut i = 0;
    while i < n {
        out.push((x % 256) as u8);
        x /= 256;
        i += 1;
    }
    out
}

// The spec's administrative instructions as frames (innermost LAST in the Rust Vec).
enum Frame<'a> {
    LblBlock { k: &'a [Instr], below: Vec<Val> },
    LblLoop { body: &'a [Instr], k: &'a [Instr], below: Vec<Val> },
    Activation { arity: usize, locals: Vec<Val>, k: &'a [Instr], below: Vec<Val> },
}

struct Config<'a> {
    code: &'a [Instr],
    stack: Vec<Val>, // top at the end
    locals: Vec<Val>,
    frames: Vec<Frame<'a>>,
}

// How a run of the machine ended (`Res` without `done`/`branch`/`returned`, which cannot
// reach the top of an invocation, and without `stuck`, which panics).
enum End {
    Done(Vec<Val>),
    Trap(Trap),
    Timeout,
}

enum Next {
    Go,
    Fin(End),
}

fn stuck(why: &str) -> ! {
    panic!("wasm_spec: stuck: {} (a validated module cannot get here)", why)
}

fn append_below(st: Vec<Val>, below: Vec<Val>) -> Vec<Val> {
    // the AnTT `st ++ below` with the top first: below, then st on top
    let mut out = below;
    for v in st.into_iter() {
        out.push(v);
    }
    out
}

// [label end], [frame end]: leave frames until there is an instruction to run.
fn settle(c: &mut Config) -> Next {
    loop {
        if !c.code.is_empty() {
            return Next::Go;
        }
        match c.frames.pop() {
            None => {
                let st = std::mem::take(&mut c.stack);
                return Next::Fin(End::Done(st));
            }
            Some(Frame::LblBlock { k, below }) | Some(Frame::LblLoop { body: _, k, below }) => {
                let st = std::mem::take(&mut c.stack);
                c.stack = append_below(st, below);
                c.code = k;
            }
            Some(Frame::Activation { arity, locals, k, below }) => {
                if c.stack.len() != arity {
                    stuck("a function ends with the wrong number of values");
                }
                let st = std::mem::take(&mut c.stack);
                c.stack = append_below(st, below);
                c.locals = locals;
                c.code = k;
            }
        }
    }
}

// [§4.4.5 return] leave a function frame with its top n values.
fn leave_frame<'a>(c: &mut Config<'a>, arity: usize, locals: Vec<Val>, k: &'a [Instr], below: Vec<Val>) {
    if c.stack.len() < arity {
        stuck("return with too few values");
    }
    let st = std::mem::take(&mut c.stack);
    let top = st[st.len() - arity..].to_vec();
    c.stack = append_below(top, below);
    c.locals = locals;
    c.code = k;
}

// [§4.4.5 br l]
fn do_br(c: &mut Config, l: u32) {
    let mut l = l;
    loop {
        match c.frames.pop() {
            None => stuck("br out of every frame"),
            Some(Frame::LblBlock { k, below }) => {
                if l == 0 {
                    c.stack = below;
                    c.code = k;
                    return;
                }
            }
            Some(Frame::LblLoop { body, k, below }) => {
                if l == 0 {
                    c.stack = Vec::new();
                    c.code = body;
                    c.frames.push(Frame::LblLoop { body, k, below });
                    return;
                }
            }
            Some(Frame::Activation { arity, locals, k, below }) => {
                if l == 0 {
                    leave_frame(c, arity, locals, k, below);
                    return;
                }
                stuck("br past a function frame");
            }
        }
        l -= 1;
    }
}

// [§4.4.5 return]
fn do_return(c: &mut Config) {
    loop {
        match c.frames.pop() {
            None => stuck("return outside a function"),
            Some(Frame::Activation { arity, locals, k, below }) => {
                leave_frame(c, arity, locals, k, below);
                return;
            }
            Some(_) => {}
        }
    }
}

fn default(t: ValType) -> Val {
    match t {
        ValType::I32 => Val::I32(0),
        ValType::I64 => Val::I64(0),
    }
}

fn has_type(t: ValType, v: Val) -> bool {
    match (t, v) {
        (ValType::I32, Val::I32(_)) => true,
        (ValType::I64, Val::I64(_)) => true,
        _ => false,
    }
}

fn types_match(ts: &[ValType], vs: &[Val]) -> bool {
    if ts.len() != vs.len() {
        return false;
    }
    let mut i = 0;
    while i < ts.len() {
        if !has_type(ts[i], vs[i]) {
            return false;
        }
        i += 1;
    }
    true
}

fn pop1(c: &mut Config) -> Val {
    match c.stack.pop() {
        Some(v) => v,
        None => stuck("pop from an empty stack"),
    }
}

fn pop_i32(c: &mut Config) -> u32 {
    match pop1(c) {
        Val::I32(n) => n,
        Val::I64(_) => stuck("i64 where i32 was expected"),
    }
}

fn pop_i64(c: &mut Config) -> u64 {
    match pop1(c) {
        Val::I64(n) => n,
        Val::I32(_) => stuck("i32 where i64 was expected"),
    }
}

/// An instantiated module: its memory, its globals, and how many instructions it has run.
pub struct Instance {
    module: Module,
    memory: Vec<u8>,
    globals: Vec<Val>,
    executed: u64,
}

// [§4.4.7 call x]
fn do_call<'a>(m: &'a Module, x: u32, c: &mut Config<'a>) {
    let f = match m.funcs.get(x as usize) {
        Some(f) => f,
        None => stuck("call of a missing function"),
    };
    let ft = &m.types[f.type_ as usize];
    let n = ft.params.len();
    if c.stack.len() < n {
        stuck("call with too few values");
    }
    let args = c.stack.split_off(c.stack.len() - n);
    if !types_match(&ft.params, &args) {
        stuck("call with arguments of the wrong types");
    }
    let mut locals = args;
    for t in f.locals.iter() {
        locals.push(default(*t));
    }
    let below = std::mem::take(&mut c.stack);
    let caller_locals = std::mem::replace(&mut c.locals, locals);
    c.frames.push(Frame::Activation { arity: ft.results.len(), locals: caller_locals, k: c.code, below });
    c.code = &f.body;
}

fn load(c: &mut Config, mem: &[u8], off: u32, n: u64, i64_: bool) -> Next {
    let a = pop_i32(c);
    match read_bytes(a as u64 + off as u64, n, mem) {
        None => Next::Fin(End::Trap(Trap::OutOfBounds)),
        Some(bs) => {
            let v = le_value(bs);
            c.stack.push(if i64_ { Val::I64(v) } else { Val::I32(v as u32) });
            Next::Go
        }
    }
}

fn store(c: &mut Config, mem: &mut [u8], off: u32, n: usize, i64_: bool) -> Next {
    let v = if i64_ { pop_i64(c) } else { pop_i32(c) as u64 };
    let a = pop_i32(c);
    if write_bytes(a as u64 + off as u64, &le_bytes(n, v), mem) {
        Next::Go
    } else {
        Next::Fin(End::Trap(Trap::OutOfBounds))
    }
}

// One instruction; `c.code` is already what follows it.
fn exec1<'a>(m: &'a Module, i: &'a Instr, c: &mut Config<'a>, mem: &mut [u8], globals: &mut [Val]) -> Next {
    match i {
        Instr::Unreachable => Next::Fin(End::Trap(Trap::Unreachable)),
        Instr::Block(b) => {
            let below = std::mem::take(&mut c.stack);
            c.frames.push(Frame::LblBlock { k: c.code, below });
            c.code = b;
            Next::Go
        }
        Instr::Loop(b) => {
            let below = std::mem::take(&mut c.stack);
            c.frames.push(Frame::LblLoop { body: b, k: c.code, below });
            c.code = b;
            Next::Go
        }
        Instr::If(a, b) => {
            let k = pop_i32(c);
            let below = std::mem::take(&mut c.stack);
            c.frames.push(Frame::LblBlock { k: c.code, below });
            c.code = if k == 0 { b } else { a };
            Next::Go
        }
        Instr::Br(l) => {
            do_br(c, *l);
            Next::Go
        }
        Instr::BrIf(l) => {
            let k = pop_i32(c);
            if k != 0 {
                do_br(c, *l);
            }
            Next::Go
        }
        Instr::Return => {
            do_return(c);
            Next::Go
        }
        Instr::Call(x) => {
            do_call(m, *x, c);
            Next::Go
        }
        Instr::Drop => {
            pop1(c);
            Next::Go
        }
        Instr::Select => {
            let k = pop_i32(c);
            let v2 = pop1(c);
            let v1 = pop1(c);
            c.stack.push(if k == 0 { v2 } else { v1 });
            Next::Go
        }
        Instr::LocalGet(x) => {
            let v = match c.locals.get(*x as usize) {
                Some(v) => *v,
                None => stuck("local.get out of range"),
            };
            c.stack.push(v);
            Next::Go
        }
        Instr::LocalSet(x) => {
            let v = pop1(c);
            if (*x as usize) >= c.locals.len() {
                stuck("local.set out of range");
            }
            c.locals[*x as usize] = v;
            Next::Go
        }
        Instr::LocalTee(x) => {
            let v = pop1(c);
            if (*x as usize) >= c.locals.len() {
                stuck("local.tee out of range");
            }
            c.locals[*x as usize] = v;
            c.stack.push(v);
            Next::Go
        }
        Instr::GlobalGet(x) => {
            let v = match globals.get(*x as usize) {
                Some(v) => *v,
                None => stuck("global.get out of range"),
            };
            c.stack.push(v);
            Next::Go
        }
        Instr::GlobalSet(x) => {
            let v = pop1(c);
            if (*x as usize) >= globals.len() {
                stuck("global.set out of range");
            }
            globals[*x as usize] = v;
            Next::Go
        }
        Instr::I32Load(o) => load(c, mem, *o, 4, false),
        Instr::I64Load(o) => load(c, mem, *o, 8, true),
        Instr::I32Load8U(o) => load(c, mem, *o, 1, false),
        Instr::I32Store(o) => store(c, mem, *o, 4, false),
        Instr::I64Store(o) => store(c, mem, *o, 8, true),
        Instr::I32Store8(o) => store(c, mem, *o, 1, false),
        Instr::I32Const(n) => {
            c.stack.push(Val::I32(*n));
            Next::Go
        }
        Instr::I64Const(n) => {
            c.stack.push(Val::I64(*n));
            Next::Go
        }
        Instr::I32Eqz => {
            let a = pop_i32(c);
            c.stack.push(Val::I32(bool32(a == 0)));
            Next::Go
        }
        Instr::I32Rel(r) => {
            let b = pop_i32(c);
            let a = pop_i32(c);
            c.stack.push(Val::I32(bool32(rel32(*r, a, b))));
            Next::Go
        }
        Instr::I32Bin(o) => {
            let b = pop_i32(c);
            let a = pop_i32(c);
            c.stack.push(Val::I32(bin32(*o, a, b)));
            Next::Go
        }
        Instr::I64Eqz => {
            let a = pop_i64(c);
            c.stack.push(Val::I32(bool32(a == 0)));
            Next::Go
        }
        Instr::I64Rel(r) => {
            let b = pop_i64(c);
            let a = pop_i64(c);
            c.stack.push(Val::I32(bool32(rel64(*r, a, b))));
            Next::Go
        }
        Instr::I64Bin(o) => {
            let b = pop_i64(c);
            let a = pop_i64(c);
            match bin64(*o, a, b) {
                Err(t) => Next::Fin(End::Trap(t)),
                Ok(v) => {
                    c.stack.push(Val::I64(v));
                    Next::Go
                }
            }
        }
        Instr::I32WrapI64 => {
            let a = pop_i64(c);
            c.stack.push(Val::I32(a as u32));
            Next::Go
        }
        Instr::I64ExtendI32U => {
            let a = pop_i32(c);
            c.stack.push(Val::I64(a as u64));
            Next::Go
        }
    }
}

// `run`: one unit of fuel per instruction executed.
fn run<'a>(m: &'a Module, c: &mut Config<'a>, mem: &mut [u8], globals: &mut [Val], fuel: &mut u64, executed: &mut u64) -> End {
    loop {
        if let Next::Fin(e) = settle(c) {
            return e;
        }
        if *fuel == 0 {
            return End::Timeout;
        }
        *fuel -= 1;
        *executed += 1;
        let (i, rest) = match c.code.split_first() {
            Some(p) => p,
            None => stuck("no instruction after settle"),
        };
        c.code = rest;
        if let Next::Fin(e) = exec1(m, i, c, mem, globals) {
            return e;
        }
    }
}

/// Instantiates (specs/Exec.antt `instantiate`), validating first: a zeroed memory of
/// `pages` × 64 KiB, the data segments written in order, the globals at their values.
pub fn instantiate(module: Module) -> Result<Instance, InstantiateError> {
    if let Err(e) = validate(&module) {
        return Err(InstantiateError::Invalid(e));
    }
    let size = module.pages as usize * 65536;
    let mut memory = Vec::with_capacity(size);
    memory.resize(size, 0u8);
    for (off, bytes) in module.datas.iter() {
        if !write_bytes(*off as u64, bytes, &mut memory) {
            return Err(InstantiateError::DataOutOfRange);
        }
    }
    let mut globals = Vec::new();
    for g in module.globals.iter() {
        globals.push(Val::I32(*g));
    }
    Ok(Instance { module, memory, globals, executed: 0 })
}

impl Instance {
    /// Runs an exported function. `fuel` is the number of instructions it may execute; what
    /// is left is written back.
    pub fn invoke(&mut self, export: &str, args: &[Val], fuel: &mut u64) -> Outcome {
        let mut index = None;
        for (n, d) in self.module.exports.iter() {
            if n.as_slice() == export.as_bytes() {
                index = Some(*d);
                break;
            }
        }
        let x = match index {
            Some(ExportDesc::Func(x)) => x,
            _ => return Outcome::NoSuchExport,
        };
        let m = &self.module;
        let f = &m.funcs[x as usize];
        let ft = &m.types[f.type_ as usize];
        if !types_match(&ft.params, args) {
            return Outcome::BadArguments;
        }
        let mut locals = args.to_vec();
        for t in f.locals.iter() {
            locals.push(default(*t));
        }
        let mut c = Config {
            code: &f.body,
            stack: Vec::new(),
            locals,
            frames: vec![Frame::Activation { arity: ft.results.len(), locals: Vec::new(), k: &[], below: Vec::new() }],
        };
        match run(m, &mut c, &mut self.memory, &mut self.globals, fuel, &mut self.executed) {
            End::Done(vs) => Outcome::Returned(vs),
            End::Trap(t) => Outcome::Trapped(t),
            End::Timeout => Outcome::OutOfFuel,
        }
    }

    pub fn memory(&self) -> &[u8] {
        &self.memory
    }

    /// Writes bytes at `at`; false, and no change, if out of range.
    pub fn write(&mut self, at: u32, bytes: &[u8]) -> bool {
        write_bytes(at as u64, bytes, &mut self.memory)
    }

    /// Instructions executed so far, over all calls.
    pub fn executed(&self) -> u64 {
        self.executed
    }
}
