//! `describe()`: the back office as a reviewer reads it, as Markdown tables and as JSON.
//!
//! Everything here is read from the checked `AdminPlan` (routes, field uses) and from the
//! policy (who each rule grants to), never from the declaration text, so the table shows what
//! will actually be served.

use cascabel_admin::{is_bulk, FieldUse, KIND_DERIVED, KIND_PERSONAL, KIND_PLAIN, KIND_SECRET};
use cascabel_lists::ListDecl;
use cascabel_json::{encode, Json, Member};
use db_query::Backend;
use db_schema::{show_field, FieldType};

use crate::{Admin, NamedRoute};

fn kind_name(kind: u8) -> &'static str {
    match kind {
        KIND_PLAIN => "plain",
        KIND_PERSONAL => "personal",
        KIND_DERIVED => "derived",
        KIND_SECRET => "secret",
        _ => "tenant",
    }
}

fn type_name(ty: &FieldType) -> String {
    match ty {
        FieldType::Int { min, max } => format!("int {}..={}", min, max),
        FieldType::Bool => "bool".to_string(),
        FieldType::Real => "real".to_string(),
        FieldType::Text { min_len, max_len } => format!("text {}..={}", min_len, max_len),
        FieldType::Blob { max_len } => format!("blob ..={}", max_len),
        FieldType::Enum { names } => format!("enum {}", names.join(", ")),
        FieldType::Ref { entity, .. } => format!("ref {}", entity),
    }
}

fn names(decl: &ListDecl, fields: &[usize]) -> Vec<String> {
    fields.iter().filter_map(|f| decl.column(*f)).map(|c| c.name.clone()).collect()
}

fn shown_names(decl: &ListDecl) -> Vec<String> {
    names(decl, decl.shown())
}

fn yes(b: bool) -> &'static str {
    if b { "yes" } else { "" }
}

fn who(grants: &[(String, String)]) -> String {
    let parts: Vec<String> = grants
        .iter()
        .filter(|(_, cell)| !cell.is_empty())
        .map(|(role, cell)| if cell == "yes" { role.clone() } else { format!("{} ({})", role, cell) })
        .collect();
    if parts.is_empty() { "nobody".to_string() } else { parts.join(", ") }
}

fn none_if_empty(v: Vec<String>) -> String {
    if v.is_empty() { "none".to_string() } else { v.join(", ") }
}

fn s(text: &str) -> Json {
    Json::Str(text.as_bytes().to_vec())
}

fn obj(members: Vec<(&str, Json)>) -> Json {
    Json::Object(members.into_iter().map(|(k, v)| Member { key: k.as_bytes().to_vec(), value: v }).collect())
}

impl<B: Backend> Admin<B> {
    fn route_who(&self, r: &NamedRoute) -> String {
        who(&self.view.grants(r.resource, r.action))
    }

    fn uses(&self, e: usize) -> &[FieldUse] {
        self.plan.entities()[e].fields.as_slice()
    }

    /// The back office as Markdown: every route with its rule and who the rule lets in, then
    /// each entity's fields with what the back office does with them.
    pub fn describe(&self) -> String {
        let mut out = String::from("## Back office routes\n\n| entity | page | method | path | rule | who |\n|---|---|---|---|---|---|\n");
        for r in self.named_routes().iter() {
            let entity = r.entity.map(|e| self.entities[e].name).unwrap_or("(audit log)");
            out.push_str(&format!(
                "| {} | {} | {} | `{}` | {}.{} | {} |\n",
                entity, r.page_name, r.method, r.path, r.resource, r.action, self.route_who(r)
            ));
        }
        out.push_str("\nEvery route is registered with `SecureBuilder::page_for`/`get_for`/`post_for` under the rule shown; rows are\nread and written only in the signed-in user's account; every write and its audit row are one transaction.\n");
        for (e, info) in self.entities.iter().enumerate() {
            out.push_str(&format!(
                "\n### {} (account column `{}`{})\n\n| field | type | kind | listed | filter | sort | shown | editable | audit value |\n|---|---|---|---|---|---|---|---|---|\n",
                info.name,
                info.def.fields[info.account].name,
                info.owner.map(|o| format!(", owner column `{}`", info.def.fields[o].name)).unwrap_or_default()
            ));
            for (i, u) in self.uses(e).iter().enumerate() {
                out.push_str(&format!(
                    "| {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                    info.def.fields[i].name,
                    type_name(&info.def.fields[i].ty),
                    kind_name(u.kind),
                    yes(u.listed),
                    yes(u.filter),
                    yes(u.sort),
                    yes(u.detail),
                    yes(u.editable),
                    yes(u.audit_value)
                ));
            }
            let l = &info.listing;
            out.push_str(&format!(
                "\nIndex page: the `cascabel_lists` list `{}`: columns {}; filters {}; sort by id or {}; {} rows a page by default, at most {}; keyset pages (`after=`, sealed cursor) or `page=`; CSV export {}.\n",
                l.name(),
                shown_names(l).join(", "),
                none_if_empty(names(l, &l.filter_fields())),
                none_if_empty(names(l, &l.sort_fields())),
                l.default_size(),
                l.max_size(),
                if l.csv() { format!("at `{}`", crate::routes::pattern_of(info.name, cascabel_admin::PAGE_EXPORT, "")) } else { "off".to_string() },
            ));
            for op in info.ops.iter().filter(|o| is_bulk(o.op)) {
                let what = match &op.value {
                    Some(v) => format!("sets `{}` to `{}` on the selected rows", info.def.fields[op.field].name, show_field(&info.def.fields[op.field], v)),
                    None => "deletes the selected rows".to_string(),
                };
                out.push_str(&format!("\nBulk action `{}` {} (rule {}.{}).\n", op.action, what, info.name, op.action));
            }
        }
        out.push_str("\nAudit log: who (principal), when, entity, row, action and changed field names; values only for\nfields marked `audit value` (plain fields only, checked by the planning core). Never secret or personal values.\n");
        out
    }

    /// The same as JSON (`cascabel_json::encode`), for tooling.
    pub fn describe_json(&self) -> Vec<u8> {
        let mut routes = Vec::new();
        for r in self.named_routes().iter() {
            let grants = self.view.grants(r.resource, r.action);
            let who = Json::Object(grants.iter().map(|(role, cell)| Member { key: role.as_bytes().to_vec(), value: s(cell) }).collect());
            routes.push(obj(vec![
                ("entity", r.entity.map(|e| s(self.entities[e].name)).unwrap_or(Json::Null)),
                ("page", s(r.page_name)),
                ("method", s(r.method)),
                ("path", s(&r.path)),
                ("rule", s(&format!("{}.{}", r.resource, r.action))),
                ("who", who),
            ]));
        }
        let mut entities = Vec::new();
        for (e, info) in self.entities.iter().enumerate() {
            let mut fields = Vec::new();
            for (i, u) in self.uses(e).iter().enumerate() {
                fields.push(obj(vec![
                    ("name", s(&info.def.fields[i].name)),
                    ("type", s(&type_name(&info.def.fields[i].ty))),
                    ("kind", s(kind_name(u.kind))),
                    ("listed", Json::Bool(u.listed)),
                    ("filter", Json::Bool(u.filter)),
                    ("sort", Json::Bool(u.sort)),
                    ("shown", Json::Bool(u.detail)),
                    ("editable", Json::Bool(u.editable)),
                    ("audit_value", Json::Bool(u.audit_value)),
                ]));
            }
            let bulk: Vec<Json> = info
                .ops
                .iter()
                .filter(|o| is_bulk(o.op))
                .map(|o| {
                    obj(vec![
                        ("name", s(o.action)),
                        ("sets", o.value.as_ref().map(|_| s(&info.def.fields[o.field].name)).unwrap_or(Json::Null)),
                        ("to", o.value.as_ref().map(|v| s(&show_field(&info.def.fields[o.field], v))).unwrap_or(Json::Null)),
                    ])
                })
                .collect();
            entities.push(obj(vec![
                ("entity", s(info.name)),
                ("account", s(&info.def.fields[info.account].name)),
                ("owner", info.owner.map(|o| s(&info.def.fields[o].name)).unwrap_or(Json::Null)),
                ("fields", Json::Array(fields)),
                ("bulk", Json::Array(bulk)),
                ("list", obj(vec![
                    ("name", s(info.listing.name())),
                    ("columns", Json::Array(shown_names(&info.listing).iter().map(|n| s(n)).collect())),
                    ("filters", Json::Array(names(&info.listing, &info.listing.filter_fields()).iter().map(|n| s(n)).collect())),
                    ("sorts", Json::Array(names(&info.listing, &info.listing.sort_fields()).iter().map(|n| s(n)).collect())),
                    ("default_size", s(&info.listing.default_size().to_string())),
                    ("max_size", s(&info.listing.max_size().to_string())),
                    ("csv", Json::Bool(info.listing.csv())),
                ])),
            ]));
        }
        let doc = obj(vec![
            ("routes", Json::Array(routes)),
            ("entities", Json::Array(entities)),
            ("audit", obj(vec![("rule", s(&format!("{}.{}", self.audit.0, self.audit.1))), ("values", s("plain fields marked audit_value only"))])),
        ]);
        encode(&doc)
    }
}
