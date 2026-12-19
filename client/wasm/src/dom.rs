// A model DOM, not a browser: what the shim does with each command of
// WASM-DESIGN.md §6.2, as a function (the executable twin of specs/Dom.antt,
// which is the specification of shim.js). Rust dialect on purpose: this is a
// test oracle, and an oracle must fail loudly (bounds-checked).
//
// - `tbl[tok][inst]` starts as one empty entry per token (inst 0); INST_INS /
//   INST_DEL / INST_RESET splice it as the shim does. A command naming a ref
//   whose entry does not exist is impossible (`apply` returns false).
// - Attributes keep DOM order: a new name is appended, ATTR on an existing
//   name replaces the value in place, FLAG on an existing name leaves it,
//   FLAG off removes. A FLAG-created attribute serialises as ` name`, an
//   ATTR-set one as ` name="value"` (the server's spelling of each).
// - `html` serialises from the root with the server's escaping
//   (cascabel_core: text `& < >`, attributes `& < > " '`); text nodes with no
//   bytes (anchors) contribute nothing.

use crate::Cmd;

const MAX_NODES: u32 = 4096;

struct Attr {
    name: Vec<u8>,
    value: Vec<u8>,
    flag: bool,
}

enum Kind {
    Elem { tag: Vec<u8>, slot: bool, attrs: Vec<Attr>, handlers: Vec<(u32, u32, u32)> },
    Text(Vec<u8>),
}

struct N {
    kind: Kind,
    parent: Option<usize>,
    children: Vec<usize>,
}

pub struct Dom {
    nodes: Vec<N>,
    tbl: Vec<Vec<Option<usize>>>,
    root: Option<usize>,
    timers: Vec<bool>,
    listens: Vec<bool>,
    effects: Vec<Cmd>,
    dispatches: Vec<u32>,
}

fn is_void(tag: &[u8]) -> bool {
    tag == b"br" || tag == b"hr" || tag == b"img" || tag == b"meta" || tag == b"link" || tag == b"input"
}

fn push_escaped(out: &mut Vec<u8>, s: &[u8], attr: bool) {
    for &b in s {
        match b {
            38 => out.extend_from_slice(b"&amp;"),
            60 => out.extend_from_slice(b"&lt;"),
            62 => out.extend_from_slice(b"&gt;"),
            34 if attr => out.extend_from_slice(b"&quot;"),
            39 if attr => out.extend_from_slice(b"&#39;"),
            _ => out.push(b),
        }
    }
}

impl Dom {
    pub fn new() -> Dom {
        Dom { nodes: Vec::new(), tbl: Vec::new(), root: None, timers: Vec::new(), listens: Vec::new(), effects: Vec::new(), dispatches: Vec::new() }
    }

    fn entry(&mut self, tok: u32) -> &mut Vec<Option<usize>> {
        while self.tbl.len() <= tok as usize {
            self.tbl.push(vec![None]);
        }
        &mut self.tbl[tok as usize]
    }

    fn get(&self, r: u32) -> Option<usize> {
        let (tok, inst) = ((r % MAX_NODES) as usize, (r / MAX_NODES) as usize);
        if tok < self.tbl.len() && inst < self.tbl[tok].len() {
            self.tbl[tok][inst]
        } else if tok >= self.tbl.len() && inst == 0 {
            None
        } else {
            None
        }
    }

    fn set(&mut self, r: u32, n: usize) -> bool {
        let (tok, inst) = (r % MAX_NODES, (r / MAX_NODES) as usize);
        let e = self.entry(tok);
        if inst < e.len() {
            e[inst] = Some(n);
            true
        } else {
            false
        }
    }

    fn create(&mut self, kind: Kind) -> usize {
        self.nodes.push(N { kind, parent: None, children: Vec::new() });
        self.nodes.len() - 1
    }

    fn detach(&mut self, n: usize) {
        if let Some(p) = self.nodes[n].parent {
            self.nodes[p].children.retain(|&c| c != n);
            self.nodes[n].parent = None;
        }
    }

    /// Whether `a` is `b` or an ancestor of `b`.
    fn contains(&self, a: usize, b: usize) -> bool {
        let mut x = Some(b);
        while let Some(y) = x {
            if y == a {
                return true;
            }
            x = self.nodes[y].parent;
        }
        false
    }

    fn is_elem(&self, n: usize) -> bool {
        matches!(self.nodes[n].kind, Kind::Elem { .. })
    }

    fn id_of(&self, n: usize) -> Option<Vec<u8>> {
        match &self.nodes[n].kind {
            Kind::Elem { attrs, .. } => attrs.iter().find(|a| a.name == b"id").map(|a| a.value.clone()),
            _ => None,
        }
    }

    fn find_id(&self, from: usize, id: &[u8]) -> Option<usize> {
        if self.id_of(from).as_deref() == Some(id) {
            return Some(from);
        }
        for &c in &self.nodes[from].children {
            if let Some(x) = self.find_id(c, id) {
                return Some(x);
            }
        }
        None
    }

    fn slots(&self, from: usize, out: &mut Vec<usize>) {
        if let Kind::Elem { slot: true, .. } = self.nodes[from].kind {
            out.push(from);
        }
        for &c in &self.nodes[from].children {
            self.slots(c, out);
        }
    }

    /// Applies one command; false if it was impossible (the shim would throw).
    pub fn apply(&mut self, cmd: &Cmd) -> bool {
        match cmd {
            Cmd::Elem { node, tag, slot } => {
                let n = self.create(Kind::Elem { tag: tag.clone(), slot: *slot, attrs: Vec::new(), handlers: Vec::new() });
                self.set(*node, n)
            }
            Cmd::Text { node, text } => {
                let n = self.create(Kind::Text(text.clone()));
                self.set(*node, n)
            }
            Cmd::Attr { node, name, value } => {
                let Some(n) = self.get(*node) else { return false };
                let Kind::Elem { attrs, .. } = &mut self.nodes[n].kind else { return false };
                match attrs.iter_mut().find(|a| &a.name == name) {
                    Some(a) => {
                        a.value = value.clone();
                        a.flag = false;
                    }
                    None => attrs.push(Attr { name: name.clone(), value: value.clone(), flag: false }),
                }
                true
            }
            Cmd::Flag { node, name, on } => {
                let Some(n) = self.get(*node) else { return false };
                let Kind::Elem { attrs, .. } = &mut self.nodes[n].kind else { return false };
                let present = attrs.iter().any(|a| &a.name == name);
                if *on && !present {
                    attrs.push(Attr { name: name.clone(), value: Vec::new(), flag: true });
                } else if !*on {
                    attrs.retain(|a| &a.name != name);
                }
                true
            }
            Cmd::On { node, event, tag, mode } => {
                let Some(n) = self.get(*node) else { return false };
                let Kind::Elem { handlers, .. } = &mut self.nodes[n].kind else { return false };
                handlers.retain(|h| h.0 != *event);
                handlers.push((*event, *tag, *mode));
                true
            }
            Cmd::Append { parent, node } => {
                let (Some(p), Some(n)) = (self.get(*parent), self.get(*node)) else { return false };
                if !self.is_elem(p) || self.contains(n, p) {
                    return false;
                }
                self.detach(n);
                self.nodes[p].children.push(n);
                self.nodes[n].parent = Some(p);
                true
            }
            Cmd::Before { next, node } => {
                let (Some(x), Some(n)) = (self.get(*next), self.get(*node)) else { return false };
                let Some(p) = self.nodes[x].parent else { return false };
                if n == x || self.contains(n, p) {
                    return false;
                }
                self.detach(n);
                let at = self.nodes[p].children.iter().position(|&c| c == x).unwrap();
                self.nodes[p].children.insert(at, n);
                self.nodes[n].parent = Some(p);
                true
            }
            Cmd::Remove { node } => {
                let Some(n) = self.get(*node) else { return false };
                self.detach(n);
                true
            }
            Cmd::SetText { node, text } => {
                let Some(n) = self.get(*node) else { return false };
                match &mut self.nodes[n].kind {
                    Kind::Text(t) => {
                        *t = text.clone();
                        true
                    }
                    _ => false,
                }
            }
            Cmd::InstIns { lo, hi, k } => {
                if lo > hi {
                    return false;
                }
                for t in *lo..*hi {
                    let e = self.entry(t);
                    if (*k as usize) + 1 > e.len() {
                        return false;
                    }
                    e.insert(*k as usize + 1, None);
                }
                true
            }
            Cmd::InstDel { lo, hi, k } => {
                if lo > hi {
                    return false;
                }
                for t in *lo..*hi {
                    let e = self.entry(t);
                    if (*k as usize) + 1 >= e.len() {
                        return false;
                    }
                    e.remove(*k as usize + 1);
                }
                true
            }
            Cmd::InstReset { lo, hi } => {
                if lo > hi {
                    return false;
                }
                for t in *lo..*hi {
                    self.entry(t).truncate(1);
                }
                true
            }
            Cmd::Root { node } => {
                let Some(n) = self.get(*node) else { return false };
                if !self.is_elem(n) {
                    return false;
                }
                if let Some(old) = self.root {
                    let mut new_slots = Vec::new();
                    self.slots(n, &mut new_slots);
                    for s in new_slots {
                        let Some(id) = self.id_of(s) else { continue };
                        if let Some(o) = self.find_id(old, &id) {
                            if o != s {
                                let kids = self.nodes[o].children.clone();
                                for k in kids {
                                    self.detach(k);
                                    self.nodes[s].children.push(k);
                                    self.nodes[k].parent = Some(s);
                                }
                            }
                        }
                    }
                }
                self.detach(n);
                self.root = Some(n);
                true
            }
            Cmd::Timer { index, .. } => {
                while self.timers.len() <= *index as usize {
                    self.timers.push(false);
                }
                self.timers[*index as usize] = true;
                true
            }
            Cmd::Untimer { index } => {
                while self.timers.len() <= *index as usize {
                    self.timers.push(false);
                }
                self.timers[*index as usize] = false;
                true
            }
            Cmd::Dispatch { tag } => {
                self.dispatches.push(*tag);
                true
            }
            Cmd::Refresh { .. } | Cmd::Call { .. } | Cmd::Reload { .. } => {
                self.effects.push(cmd.clone());
                true
            }
            Cmd::Listen { index, .. } => {
                while self.listens.len() <= *index as usize {
                    self.listens.push(false);
                }
                self.listens[*index as usize] = true;
                true
            }
            Cmd::Unlisten { index } => {
                while self.listens.len() <= *index as usize {
                    self.listens.push(false);
                }
                self.listens[*index as usize] = false;
                true
            }
        }
    }

    fn write(&self, n: usize, out: &mut Vec<u8>) {
        match &self.nodes[n].kind {
            Kind::Text(t) => push_escaped(out, t, false),
            Kind::Elem { tag, attrs, .. } => {
                out.push(b'<');
                out.extend_from_slice(tag);
                for a in attrs {
                    out.push(b' ');
                    out.extend_from_slice(&a.name);
                    if !a.flag {
                        out.extend_from_slice(b"=\"");
                        push_escaped(out, &a.value, true);
                        out.push(b'"');
                    }
                }
                out.push(b'>');
                if is_void(tag) {
                    return;
                }
                for &c in &self.nodes[n].children {
                    self.write(c, out);
                }
                out.extend_from_slice(b"</");
                out.extend_from_slice(tag);
                out.push(b'>');
            }
        }
    }

    /// The serialisation of the island's root (empty before ROOT).
    pub fn html(&self) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(r) = self.root {
            self.write(r, &mut out);
        }
        out
    }

    /// Which timers run, by subscription index (indices never started read as false).
    pub fn timers(&self) -> Vec<bool> {
        self.timers.clone()
    }

    /// Which channel listens are active, by listen index (indices never started read as false).
    pub fn listens(&self) -> Vec<bool> {
        self.listens.clone()
    }

    /// The effect commands applied since the last call (REFRESH, CALL, RELOAD).
    pub fn take_effects(&mut self) -> Vec<Cmd> {
        std::mem::take(&mut self.effects)
    }

    /// The DISPATCH tags applied since the last call.
    pub fn take_dispatches(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.dispatches)
    }

    /// (ref, event, tag, mode) of every handler on an element reachable from the root, in document order.
    pub fn handles(&self) -> Vec<(u32, u32, u32, u32)> {
        let mut out = Vec::new();
        if let Some(r) = self.root {
            self.handles_from(r, &mut out);
        }
        out
    }

    fn ref_of(&self, n: usize) -> u32 {
        for (tok, e) in self.tbl.iter().enumerate() {
            for (inst, x) in e.iter().enumerate() {
                if *x == Some(n) {
                    return (inst as u32) * MAX_NODES + tok as u32;
                }
            }
        }
        u32::MAX
    }

    fn handles_from(&self, n: usize, out: &mut Vec<(u32, u32, u32, u32)>) {
        if let Kind::Elem { handlers, .. } = &self.nodes[n].kind {
            for h in handlers {
                out.push((self.ref_of(n), h.0, h.1, h.2));
            }
        }
        for &c in &self.nodes[n].children {
            self.handles_from(c, out);
        }
    }
}
