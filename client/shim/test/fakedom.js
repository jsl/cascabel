// A small model `document` for driving the REAL shim under Node (client/WASM-DESIGN.md §10.3).
// It implements exactly the DOM surface shim.js touches, strictly (a missing node or a bad
// insertBefore throws, as a browser would), plus `html(node)`: the serialisation that
// client_expr::render uses (attributes in insertion order, a flag set by toggleAttribute is
// written bare, text escapes & < >, attribute values & < > " '), and `Raw` nodes for
// innerHTML (kept verbatim; the shim only ever assigns a server fragment there).
"use strict";
const VOID = new Set(["br", "hr", "img", "input", "meta", "link"]);

class Node {
  constructor(doc) { this.ownerDocument = doc; this.parentNode = null; this.childNodes = []; }
  get firstChild() { return this.childNodes[0] || null; }
  get isConnected() { let n = this; while (n.parentNode) n = n.parentNode; return n === this.ownerDocument; }
  get children() { return this.childNodes.filter((c) => c.nodeType === 1); }
  get lastElementChild() { const c = this.children; return c[c.length - 1] || null; }
  appendChild(c) { return this.insertBefore(c, null); }
  insertBefore(c, ref) {
    if (!(c instanceof Node)) throw new TypeError("not a node");
    for (let n = this; n; n = n.parentNode) if (n === c) throw new Error("HierarchyRequestError");
    if (c.parentNode) c.remove();
    const i = ref === null ? this.childNodes.length : this.childNodes.indexOf(ref);
    if (i < 0) throw new Error("NotFoundError: reference is not a child");
    c.parentNode = this; this.childNodes.splice(i, 0, c); return c;
  }
  replaceChild(nu, old) { this.insertBefore(nu, old); old.remove(); return old; }
  remove() {
    if (!this.parentNode) return;
    const p = this.parentNode.childNodes; p.splice(p.indexOf(this), 1); this.parentNode = null;
  }
  replaceWith(nu) { if (!this.parentNode) throw new Error("no parent"); this.parentNode.replaceChild(nu, this); }
  append(...ns) { for (const n of ns) this.appendChild(n); }
  descendants(out = []) { for (const c of this.childNodes) { out.push(c); c.descendants(out); } return out; }
  querySelectorAll(sel) {
    const els = this.descendants().filter((n) => n.nodeType === 1);
    if (sel === "[id]") return els.filter((e) => e.hasAttribute("id"));
    if (/^\.[\w-]+$/.test(sel)) return els.filter((e) => e.classList.contains(sel.slice(1)));
    const m = /^([a-z]+)\[([a-z-]+)="([^"]*)"\]$/.exec(sel);
    if (m) return els.filter((e) => e.localName === m[1] && e.getAttribute(m[2]) === m[3]);
    throw new Error("fakedom: unsupported selector " + sel);
  }
  querySelector(sel) { return this.querySelectorAll(sel)[0] || null; }
  addEventListener(type, fn) { (this.ls || (this.ls = [])).push([type, fn]); }
  dispatchEvent(ev) {
    ev.target = this;
    for (let n = this; n && !ev.stopped; n = n.parentNode) {
      for (const [t, fn] of n.ls || []) if (t === ev.type) fn(ev);
    }
    return !ev.defaultPrevented;
  }
}
class Text extends Node {
  constructor(doc, data) { super(doc); this.nodeType = 3; this.data = String(data); }
}
class Raw extends Node {                 // innerHTML content, kept as text
  constructor(doc, html) { super(doc); this.nodeType = 99; this.html = html; }
}
class Element extends Node {
  constructor(doc, tag) {
    super(doc);
    if (!/^[a-z][a-z0-9]*$/.test(tag)) throw new Error("InvalidCharacterError: " + tag);
    this.nodeType = 1; this.localName = tag; this.tagName = tag.toUpperCase(); this.attrs = [];
  }
  find(n) { return this.attrs.find((a) => a.name === n); }
  hasAttribute(n) { return !!this.find(n); }
  getAttribute(n) { const a = this.find(n); return a ? a.value : null; }
  setAttribute(n, v) {
    if (!/^[a-z][a-z0-9_-]*$/i.test(n)) throw new Error("InvalidCharacterError: " + n);
    const a = this.find(n);
    if (a) { a.value = String(v); a.flag = false; } else this.attrs.push({ name: n, value: String(v), flag: false });
  }
  removeAttribute(n) { this.attrs = this.attrs.filter((a) => a.name !== n); }
  toggleAttribute(n, force) {
    if (force && !this.find(n)) this.attrs.push({ name: n, value: "", flag: true });
    if (!force) this.removeAttribute(n);
    return !!force;
  }
  get id() { return this.getAttribute("id") || ""; }
  get name() { return this.getAttribute("name") || ""; }
  get action() { return this.getAttribute("action") || ""; }
  get value() { return this.dirty ? this.v : this.getAttribute("value") || ""; }
  set value(v) { this.dirty = true; this.v = String(v); }
  get classList() { const cs = (this.getAttribute("class") || "").split(/\s+/); return { contains: (c) => cs.includes(c) }; }
  set innerHTML(h) { for (const c of [...this.childNodes]) c.remove(); this.appendChild(new Raw(this.ownerDocument, h)); }
}
class Document extends Node {
  constructor() {
    super(null); this.ownerDocument = this; this.nodeType = 9; this.readyState = "complete";
    this.body = this.createElement("body"); this.appendChild(this.body);
  }
  createElement(t) { return new Element(this, t); }
  createTextNode(d) { return new Text(this, d); }
  getElementById(id) { return this.descendants().find((n) => n.nodeType === 1 && n.id === id) || null; }
}

const escText = (s) => s.replace(/[&<>]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;" })[c]);
const escAttr = (s) => s.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
// noSlots: leave out the children of slot elements (the shim marks them `__cws`).
function html(n, noSlots) {
  if (n.nodeType === 3) return escText(n.data);
  if (n.nodeType === 99) return n.html;
  let s = "<" + n.localName;
  for (const a of n.attrs) s += a.flag ? " " + a.name : " " + a.name + '="' + escAttr(a.value) + '"';
  s += ">";
  if (VOID.has(n.localName)) return s;
  const kids = noSlots && n.__cws ? [] : n.childNodes;
  return s + kids.map((c) => html(c, noSlots)).join("") + "</" + n.localName + ">";
}
function event(type) {
  return { type, target: null, defaultPrevented: false, stopped: false, preventDefault() { this.defaultPrevented = true; } };
}
module.exports = { Document, html, event };
