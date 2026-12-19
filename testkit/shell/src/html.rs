//! A small HTML tree for assertions. It reads the markup Cascabel's typed `Html` produces
//! (and the islands' server render): elements, void elements, attributes, text, the five
//! entities `escape_text` writes, `<!DOCTYPE html>`, and the raw text of `script`/`style`.
//! It is not a general HTML5 parser: an end tag that does not match the open element is an
//! error (`KitError::NotHtml`), because typed markup never produces one.
//!
//! Queries take typed selectors made from the same `Tag`, `VoidTag`, `AttrName` and `Flag`
//! the app built its markup with, so a selector cannot name an attribute the framework
//! cannot write.

use cascabel::pure::{attr_name, flag_name, tag_name, void_tag_name, AttrName, Flag, Tag, VoidTag};

use crate::error::{Failure, KitError};

/// One node: an element (`tag` non-empty) or a text node (`tag` empty).
#[derive(Clone, Debug)]
pub struct Node {
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub text: String,
    pub children: Vec<usize>,
    pub parent: Option<usize>,
}

/// A parsed document: node 0 is a synthetic root holding the top-level nodes.
#[derive(Clone, Debug)]
pub struct Doc {
    nodes: Vec<Node>,
}

const VOID: [&str; 6] = ["br", "hr", "img", "meta", "link", "input"];

fn decode_entities(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw).to_string();
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&#x27;", "'").replace("&amp;", "&")
}

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b':'
}

fn bad(detail: String) -> Failure {
    Failure::new(KitError::NotHtml, detail)
}

impl Doc {
    /// The tree of `bytes`, or `NotHtml` with the offset where reading stopped.
    pub fn parse(bytes: &[u8]) -> Result<Doc, Failure> {
        let mut nodes = vec![Node { tag: String::new(), attrs: Vec::new(), text: String::new(), children: Vec::new(), parent: None }];
        let mut open: Vec<usize> = vec![0];
        let mut i = 0;
        let n = bytes.len();
        while i < n {
            if bytes[i] != b'<' {
                let start = i;
                while i < n && bytes[i] != b'<' {
                    i += 1;
                }
                let parent = *open.last().unwrap_or(&0);
                let text = decode_entities(&bytes[start..i]);
                Doc::push(&mut nodes, parent, Node { tag: String::new(), attrs: Vec::new(), text, children: Vec::new(), parent: Some(parent) });
                continue;
            }
            if bytes[i..].starts_with(b"<!") {
                match bytes[i..].iter().position(|b| *b == b'>') {
                    Some(k) => i += k + 1,
                    None => return Err(bad(format!("unclosed declaration at byte {}", i))),
                }
                continue;
            }
            if bytes[i..].starts_with(b"</") {
                let start = i + 2;
                let mut j = start;
                while j < n && is_name_byte(bytes[j]) {
                    j += 1;
                }
                if j >= n || bytes[j] != b'>' {
                    return Err(bad(format!("malformed end tag at byte {}", i)));
                }
                let name = String::from_utf8_lossy(&bytes[start..j]).to_ascii_lowercase();
                let top = *open.last().unwrap_or(&0);
                if top == 0 || nodes[top].tag != name {
                    return Err(bad(format!("end tag </{}> at byte {} does not close <{}>", name, i, nodes[top].tag)));
                }
                open.pop();
                i = j + 1;
                continue;
            }
            // A start tag.
            let start = i + 1;
            let mut j = start;
            while j < n && is_name_byte(bytes[j]) {
                j += 1;
            }
            if j == start {
                return Err(bad(format!("'<' not starting a tag at byte {}", i)));
            }
            let tag = String::from_utf8_lossy(&bytes[start..j]).to_ascii_lowercase();
            let mut attrs: Vec<(String, String)> = Vec::new();
            let mut self_closing = false;
            loop {
                while j < n && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j >= n {
                    return Err(bad(format!("unclosed tag <{}>", tag)));
                }
                if bytes[j] == b'>' {
                    j += 1;
                    break;
                }
                if bytes[j] == b'/' && j + 1 < n && bytes[j + 1] == b'>' {
                    self_closing = true;
                    j += 2;
                    break;
                }
                let a0 = j;
                while j < n && is_name_byte(bytes[j]) {
                    j += 1;
                }
                if j == a0 {
                    return Err(bad(format!("bad attribute in <{}> at byte {}", tag, j)));
                }
                let name = String::from_utf8_lossy(&bytes[a0..j]).to_ascii_lowercase();
                let mut value = String::new();
                if j < n && bytes[j] == b'=' {
                    j += 1;
                    if j < n && bytes[j] == b'"' {
                        let v0 = j + 1;
                        match bytes[v0..].iter().position(|b| *b == b'"') {
                            Some(k) => {
                                value = decode_entities(&bytes[v0..v0 + k]);
                                j = v0 + k + 1;
                            }
                            None => return Err(bad(format!("unclosed attribute value in <{}>", tag))),
                        }
                    } else {
                        let v0 = j;
                        while j < n && !bytes[j].is_ascii_whitespace() && bytes[j] != b'>' {
                            j += 1;
                        }
                        value = decode_entities(&bytes[v0..j]);
                    }
                }
                attrs.push((name, value));
            }
            let parent = *open.last().unwrap_or(&0);
            let id = Doc::push(&mut nodes, parent, Node { tag: tag.clone(), attrs, text: String::new(), children: Vec::new(), parent: Some(parent) });
            i = j;
            if tag == "script" || tag == "style" {
                let close = format!("</{}>", tag);
                match bytes[i..].windows(close.len()).position(|w| w == close.as_bytes()) {
                    Some(k) => {
                        if k > 0 {
                            let text = String::from_utf8_lossy(&bytes[i..i + k]).to_string();
                            Doc::push(&mut nodes, id, Node { tag: String::new(), attrs: Vec::new(), text, children: Vec::new(), parent: Some(id) });
                        }
                        i += k + close.len();
                    }
                    None => return Err(bad(format!("unclosed <{}>", tag))),
                }
                continue;
            }
            if !self_closing && !VOID.contains(&tag.as_str()) {
                open.push(id);
            }
        }
        if open.len() > 1 {
            let top = open[open.len() - 1];
            return Err(bad(format!("<{}> is never closed", nodes[top].tag)));
        }
        Ok(Doc { nodes })
    }

    fn push(nodes: &mut Vec<Node>, parent: usize, node: Node) -> usize {
        let id = nodes.len();
        nodes.push(node);
        nodes[parent].children.push(id);
        id
    }

    pub fn node(&self, id: usize) -> &Node {
        &self.nodes[id]
    }

    /// Every element matching `sel`, in document order.
    pub fn find(&self, sel: &Sel) -> Vec<usize> {
        (1..self.nodes.len())
            .filter(|&id| !self.nodes[id].tag.is_empty() && sel.matches(&self.nodes[id]))
            .filter(|&id| match &sel.contains {
                Some(t) => self.text(id).contains(t.as_str()),
                None => true,
            })
            .collect()
    }

    /// Elements matching `sel` inside element `within` (not counting it).
    pub fn find_in(&self, within: usize, sel: &Sel) -> Vec<usize> {
        self.find(sel).into_iter().filter(|&id| self.is_inside(id, within)).collect()
    }

    fn is_inside(&self, mut id: usize, within: usize) -> bool {
        while let Some(p) = self.nodes[id].parent {
            if p == within {
                return true;
            }
            id = p;
        }
        false
    }

    /// The one element matching `sel`; `Element` unless exactly one does.
    pub fn one(&self, sel: &Sel) -> Result<usize, Failure> {
        let found = self.find(sel);
        if found.len() == 1 {
            Ok(found[0])
        } else {
            Err(Failure::new(KitError::Element, format!("{} matched {} elements, expected 1", sel.describe(), found.len())))
        }
    }

    /// `Element` unless exactly `count` elements match.
    pub fn expect_count(&self, sel: &Sel, count: usize) -> Result<(), Failure> {
        let found = self.find(sel).len();
        crate::error::ensure(found == count, KitError::Element, || format!("{} matched {} elements, expected {}", sel.describe(), found, count))
    }

    /// The text of element `id` and everything inside it, entities decoded.
    pub fn text(&self, id: usize) -> String {
        let mut out = String::new();
        self.collect_text(id, &mut out);
        out
    }

    fn collect_text(&self, id: usize, out: &mut String) {
        let node = &self.nodes[id];
        if node.tag.is_empty() {
            out.push_str(&node.text);
        }
        for &c in node.children.iter() {
            self.collect_text(c, out);
        }
    }

    /// The value of `name` on element `id`.
    pub fn attr(&self, id: usize, name: AttrName) -> Option<&str> {
        let key = String::from_utf8_lossy(attr_name(name)).to_string();
        self.nodes[id].attrs.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str())
    }

    /// Whether boolean attribute `flag` is on element `id`.
    pub fn has_flag(&self, id: usize, flag: Flag) -> bool {
        let key = String::from_utf8_lossy(flag_name(flag)).to_string();
        self.nodes[id].attrs.iter().any(|(k, _)| *k == key)
    }

    /// `Content` unless element `id`'s text contains `want`.
    pub fn expect_text(&self, id: usize, want: &str) -> Result<(), Failure> {
        let got = self.text(id);
        crate::error::ensure(got.contains(want), KitError::Content, || format!("<{}> text {:?} does not contain {:?}", self.nodes[id].tag, got, want))
    }

    pub fn len(&self) -> usize {
        self.nodes.len() - 1
    }
}

/// A typed selector: a tag (or any), and attributes that must be present with a value.
#[derive(Clone, Debug)]
pub struct Sel {
    tag: Option<String>,
    attrs: Vec<(String, Option<String>)>,
    contains: Option<String>,
}

impl Sel {
    pub fn tag(tag: Tag) -> Sel {
        Sel { tag: Some(String::from_utf8_lossy(tag_name(tag)).to_string()), attrs: Vec::new(), contains: None }
    }

    pub fn void(tag: VoidTag) -> Sel {
        Sel { tag: Some(String::from_utf8_lossy(void_tag_name(tag)).to_string()), attrs: Vec::new(), contains: None }
    }

    /// Any element.
    pub fn any() -> Sel {
        Sel { tag: None, attrs: Vec::new(), contains: None }
    }

    /// The element whose `id` is `id`.
    pub fn id(id: &str) -> Sel {
        Sel::any().attr(AttrName::Id, id)
    }

    /// `name` must equal `value` (for `class`: be one of its words).
    pub fn attr(mut self, name: AttrName, value: &str) -> Sel {
        self.attrs.push((String::from_utf8_lossy(attr_name(name)).to_string(), Some(value.to_string())));
        self
    }

    /// Boolean attribute `flag` must be present.
    pub fn flag(mut self, flag: Flag) -> Sel {
        self.attrs.push((String::from_utf8_lossy(flag_name(flag)).to_string(), None));
        self
    }

    /// The element's text (with everything inside it) must contain `text`.
    pub fn with_text(mut self, text: &str) -> Sel {
        self.contains = Some(text.to_string());
        self
    }

    fn matches(&self, node: &Node) -> bool {
        if let Some(t) = &self.tag {
            if *t != node.tag {
                return false;
            }
        }
        for (k, want) in self.attrs.iter() {
            let got = node.attrs.iter().find(|(name, _)| name == k);
            let ok = match (got, want) {
                (None, _) => false,
                (Some(_), None) => true,
                (Some((_, v)), Some(w)) => if k == "class" { v.split(' ').any(|c| c == w) } else { v == w },
            };
            if !ok {
                return false;
            }
        }
        true
    }

    /// The selector as text, for failure details: `form.cascabel-form[name=title]`.
    pub fn describe(&self) -> String {
        let mut out = self.tag.clone().unwrap_or_else(|| "*".to_string());
        for (k, v) in self.attrs.iter() {
            match v {
                Some(v) => out.push_str(&format!("[{}={}]", k, v)),
                None => out.push_str(&format!("[{}]", k)),
            }
        }
        if let Some(t) = &self.contains {
            out.push_str(&format!(":text({})", t));
        }
        out
    }
}
