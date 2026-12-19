//! View helpers over `crate::pure::Html`. There is no `view!` macro: views
//! are function calls, and components are plain functions returning `Html`
//! (with a struct for their props when there are several). Text and
//! attribute values are always escaped by the core, element and attribute
//! names come from fixed enums, and URL attributes take an `Href`.

use crate::pure::{AttrName, Attrs, Href, Html, InForm, InRow, InRowGroup, InSelect, InTable, Node, Tag, UrlAttr, VoidTag};

/// An element with children.
pub fn el(tag: Tag, attrs: Attrs, children: Vec<Html>) -> Html {
    Html::element(tag, attrs, fragment(children))
}

/// A void element (`br`, `hr`, `img`, `meta`, `link`; `input` is a form
/// item, see `crate::Field::input` and `input`).
pub fn void(tag: VoidTag, attrs: Attrs) -> Html {
    Html::void_element(tag, attrs)
}

/// Escaped text.
pub fn text(value: &str) -> Html {
    Html::text(value.as_bytes())
}

/// Several nodes in a row.
pub fn fragment(parts: Vec<Html>) -> Html {
    let mut out = Html::empty();
    for part in parts {
        out.push(part);
    }
    out
}

/// No attributes.
pub fn attrs() -> Attrs {
    Attrs::new()
}

/// `class="..."`, the most common attribute.
pub fn class(value: &str) -> Attrs {
    Attrs::new().set(AttrName::Class, value.as_bytes())
}

/// A same-origin link written in the program. Panics on a path that isn't a
/// valid `Href`, which is a bug in the program, not in a request.
pub fn href(path: &'static str) -> Href {
    match Href::from_static(path.as_bytes()) {
        Some(href) => href,
        None => panic!("not a same-origin path: {:?}", path),
    }
}

/// `<a href=...>label</a>`.
pub fn link(to: &Href, label: &str) -> Html {
    Html::element(Tag::A, Attrs::new().url(UrlAttr::Href, to), text(label))
}

/// `<script src=... defer></script>` for a same-origin script file, such
/// as a client runtime served with `Response::static_bytes`.
pub fn script(src: &Href) -> Html {
    Html::script_src(src)
}

// ---------------------------------------------------------------------------
// Tables and forms: valid nesting by types (`crate::pure::Node<C>`).
// A table takes only table parts, a row group only rows, a row only cells;
// cells take any `Html`. A form takes form items (`Node<InForm>`).
// ---------------------------------------------------------------------------

/// Several nodes of one context in a row.
pub fn nodes<C>(parts: Vec<Node<C>>) -> Node<C> {
    let mut out = Node::empty();
    for part in parts {
        out.push(part);
    }
    out
}

/// `<table attrs>parts</table>`.
pub fn table(attrs: Attrs, parts: Vec<Node<InTable>>) -> Html {
    Html::table(attrs, nodes(parts))
}

pub fn caption(children: Vec<Html>) -> Node<InTable> {
    Node::<InTable>::caption(Attrs::new(), fragment(children))
}

pub fn thead(rows: Vec<Node<InRowGroup>>) -> Node<InTable> {
    Node::<InTable>::thead(Attrs::new(), nodes(rows))
}

pub fn tbody(rows: Vec<Node<InRowGroup>>) -> Node<InTable> {
    Node::<InTable>::tbody(Attrs::new(), nodes(rows))
}

pub fn tfoot(rows: Vec<Node<InRowGroup>>) -> Node<InTable> {
    Node::<InTable>::tfoot(Attrs::new(), nodes(rows))
}

pub fn tr(attrs: Attrs, cells: Vec<Node<InRow>>) -> Node<InRowGroup> {
    Node::<InRowGroup>::tr(attrs, nodes(cells))
}

pub fn th(attrs: Attrs, children: Vec<Html>) -> Node<InRow> {
    Node::<InRow>::th(attrs, fragment(children))
}

pub fn td(attrs: Attrs, children: Vec<Html>) -> Node<InRow> {
    Node::<InRow>::td(attrs, fragment(children))
}

/// `<form method="post" action=...>items</form>`.
pub fn post_form(action: &Href, items: Vec<Node<InForm>>) -> Html {
    Html::form(Attrs::new().set(AttrName::Method, b"post").url(UrlAttr::Action, action), nodes(items))
}

/// `<form method="get" action=...>items</form>`, such as a search form.
pub fn get_form(action: &Href, items: Vec<Node<InForm>>) -> Html {
    Html::form(Attrs::new().set(AttrName::Method, b"get").url(UrlAttr::Action, action), nodes(items))
}

/// `<form ...>` with the caller's attributes, for example `data-*` ones for
/// a client runtime. Set `method` and `action` yourself.
pub fn form_with(attrs: Attrs, items: Vec<Node<InForm>>) -> Html {
    Html::form(attrs, nodes(items))
}

/// Form items inside a flow element such as `Tag::P` or `Tag::Div`.
pub fn group(tag: Tag, attrs: Attrs, items: Vec<Node<InForm>>) -> Node<InForm> {
    Node::<InForm>::group(tag, attrs, nodes(items))
}

/// `<fieldset><legend>legend</legend>items</fieldset>`.
pub fn fieldset(legend: &str, items: Vec<Node<InForm>>) -> Node<InForm> {
    Node::<InForm>::fieldset(Attrs::new(), text(legend), nodes(items))
}

/// Flow content inside a form, such as help text.
pub fn in_form(children: Vec<Html>) -> Node<InForm> {
    Node::<InForm>::flow(fragment(children))
}

/// `<button type="submit">label</button>`.
pub fn submit(label: &str) -> Node<InForm> {
    Node::<InForm>::button(Attrs::new().set(AttrName::Type, b"submit"), text(label))
}

/// An `<input>` that isn't tied to a `Field`, such as a search box.
pub fn input(attrs: Attrs) -> Node<InForm> {
    Node::<InForm>::input(attrs)
}


/// `<select attrs>options</select>`.
pub fn select(attrs: Attrs, options: Vec<Node<InSelect>>) -> Node<InForm> {
    Node::<InForm>::select(attrs, nodes(options))
}

/// `<option value=...>label</option>`, selected or not.
pub fn option(value: &str, label: &str, selected: bool) -> Node<InSelect> {
    Node::<InSelect>::option(
        Attrs::new().set(AttrName::Value, value.as_bytes()).flag(crate::pure::Flag::Selected, selected),
        label.as_bytes(),
    )
}

/// A complete document: doctype, `<html lang>`, a head with charset and
/// title, and the body.
pub fn document(title: &str, head: Vec<Html>, body: Vec<Html>) -> Html {
    let mut head_children = vec![
        void(VoidTag::Meta, Attrs::new().set(AttrName::Charset, b"utf-8")),
        void(
            VoidTag::Meta,
            Attrs::new().set(AttrName::Name, b"viewport").set(AttrName::Content, b"width=device-width, initial-scale=1"),
        ),
        el(Tag::Title, attrs(), vec![text(title)]),
    ];
    for part in head {
        head_children.push(part);
    }
    fragment(vec![
        Html::doctype(),
        el(
            Tag::HtmlRoot,
            Attrs::new().set(AttrName::Lang, b"en"),
            vec![el(Tag::Head, attrs(), head_children), el(Tag::Body, attrs(), body)],
        ),
    ])
}
