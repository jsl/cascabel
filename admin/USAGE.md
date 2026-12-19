# Back office (`admin/`): usage for an agent building an app

You declare which entities appear and what may be done to them. The framework derives the
pages (index with filter, sort and pages; detail; create; edit; delete with confirmation;
bulk actions; an optional CSV export; an audit log), registers each under a policy rule,
scopes every row to the signed-in user's account, and writes an audit row in the same
transaction as each change. Every index page, its export and the audit page are
[`cascabel_lists`](../lists/USAGE.md) lists derived from the declaration: the back office has
no filter, sort, paging or CSV code of its own.

## What you write

1. Add `cascabel_admin_web::audit_entity()` to your `Schema`.
2. In your `PolicyDecl`, declare the admin actions on each resource and grant them:
   `admin_view` (index, detail), `admin_create`, `admin_edit`, `admin_delete`, `admin_export`
   (only for an `exportable()` entity), one action per bulk action (its name), and
   `audit.view` for the audit page.
3. Write one `AdminDecl`, build `Admin::new(decl, db, &access)` before `Router::secure(access)`,
   and call `admin.register(builder)`. Your state implements `HasAdmin`.
4. Give the lists' page cursors a key of their own: `admin.with_cursor_key(Hmac::from_secret(..))`
   from a configured secret (the example's `CURSOR_KEY`). Without it a random key is made at
   start-up, so `Next` links stop working when the process restarts (400 `lists.bad_cursor`)
   and are refused by another process. Never reuse the session key.

The example below is copied from `examples/backoffice/src/main.rs`, which
`tools/agent/check admin` builds and runs (`backoffice --self-check`, 246 checks) and
`check-with-rattle.sh` checks this block against, line by line.

<!-- usage:begin -->
```rust
fn admin_decl() -> AdminDecl {
    AdminDecl::new()
        .entity(
            EntityDecl::tenant_scoped("project", "account")
                .owner("owner")
                .list(&["name", "status", "budget"])
                .filter(&["status"])
                .sort(&["name", "budget"])
                .detail(&["created_day"])
                .editable(&["name", "status", "budget", "client_email"])
                .personal(&["client_email"])
                .secret(&["api_token"])
                .derived(&["created_day"])
                .audit_values(&["status", "budget"])
                .creatable()
                .deletable()
                .exportable()
                .bulk_set("pause", "status", "paused"),
        )
        // … the `task` entity (see the example), then the closing parenthesis
}
impl HasAdmin for App {
    type Store = Store;
    fn admin(&self) -> &Admin<Store> {
        &self.admin
    }
}
fn registrations(admin: &Admin<Store>, access: Access) -> SecureBuilder<App> {
    let b = Router::secure(access)
        .public_page("/login", login_page)
        .public_post_read("/login", login)
        .page_for("/", Guard::new("project", "view"), home);
    admin.register(b)
}
```
<!-- usage:end -->

Read the result as a table: `admin.describe()` (Markdown: every route, its rule and which
roles it lets in; every field and what the back office does with it; each index page's list:
columns, filters, sort keys, page sizes, export) and `admin.describe_json()` (the same, as
JSON). `backoffice --review` prints it.

## Linking to the back office from the app

Ask the admin for a typed route; never write `/admin/...` yourself. The routes are built from
the same declaration and the same route constructors whose patterns `register` mounts (it
passes the derived pattern string to the router), so a route exists exactly for a page the back
office serves (tested, not proved):

```rust
// in the example's home page (examples/backoffice/src/main.rs)
if let Some(projects) = app.admin.route("project", EntityPage::Index) {
    main.push(el(Tag::P, Attrs::new(), vec![link(&projects.href(), "Projects (back office)")]));
}
```

| Call | Gives | `None` when |
|---|---|---|
| `admin.route(entity, EntityPage::Index \| New \| Export)` | `AdminRoute0`: `href()`, `path()` (to add a query), `pattern()`, `rule()`, `route()` | `entity` is not a back-office entity (unknown, or `global` reference data, which has no pages); `New` without `creatable()`; `Export` without `exportable()` |
| `admin.row_route(entity, RowPage::Detail \| Edit \| ConfirmDelete)` | `AdminRoute1`: `href(id)`, `path(id)`, ... (`id: u64`, a row's positive id) | as above; `Edit` without `editable` fields; `ConfirmDelete` without `deletable()` |
| `admin.audit_route()` | `AdminRoute0` for `/admin/audit` | never (the plan always derives it) |

Enforced by types: an `AdminRoute0`/`AdminRoute1` cannot be written as a struct literal, and a
row link needs the id (`broken/forge_admin_route.rs`, `broken/row_link_without_id.rs`). Tested,
not proved: that the routes returned are exactly the mounted GET pages
(`backoffice --self-check`, `typed_routes`, with planted bugs). A route says where the page
is, not who may open it: the router still checks `rule()` (e.g. `project.admin_view`), so a
member following the link gets `403`. `route()` is a `RoutePattern`, so an app that checks its
links with `cascabel_link::Links::page` can pass it. The entity name is a `&str` the app
writes; a typo is `None` at run time, not a compile error.

## The index page is a `cascabel_lists` list

For each entity, `cascabel_admin::list_shape` takes the plan's field uses and gives the list's
columns (`list`ed fields, shown in the order you listed them), filters (`filter`), sort keys
(`sort`) and the fields the list hides (secret and tenant). The shell declares
`list(entity, ..).tenant(account).columns(..).filter(..).sort(..).hide(..).page_size(25, 100)`
(and `.csv()` when `exportable`), then checks that the finished declaration permits exactly
those fields. So the query string is `cascabel_lists`'s:

| Query | Meaning |
|---|---|
| `status=paused` (repeat for "any of"), `budget.min=`/`budget.max=` (Int), `name.prefix=` (Text) | filters, on declared `filter` fields only |
| `sort=budget`, `sort=-budget`, `sort=id` | order, on declared `sort` fields or the id; ties by id |
| `size=1..100` | rows per page (25 by default) |
| `after=<cursor>` (the `Next` link) or `page=n` | keyset page (sealed cursor) or offset page (n ≤ 10000) |
| `bulk=<action>&ids=1&ids=2` | the back office's own: confirm a bulk action (at most 100 ids) |

`GET /admin/<entity>/export` (an `exportable()` entity, rule `admin_export`) answers the same
query, every page, as CSV: `id` and the listed columns only, RFC 4180, cells that would start
a spreadsheet formula neutralised, refused past 100,000 rows. A listed `personal` field is in
the export: list it only if those holding `admin_export` may download it. The audit page is a
list too (`size=`, `after=`, newest first).

## Forms: what a browser sends, and how it is read

The create and edit forms are derived from the schema (`db_schema::form_fields`), and what a
browser sends from them is exactly what the handlers read. Per field type:

| Field | Control | A browser sends | Read as |
|---|---|---|---|
| Bool, not null | one checkbox, `value="true"` (no hidden twin) | `F=true` when checked, **nothing** when unchecked | checked: its value (`true`); key missing: **false** |
| Bool, nullable | a select: `(none)`, `true`, `false` | `F=`, `F=true`, `F=false` | null, true, false |
| Int, Ref | a text box (`inputmode=numeric`) | `F=<text>` | the number; `""` is null if nullable, else `required` |
| Enum | a select (with `(none)` first if nullable) | the selected option | the name; `""` is null if nullable |
| Text, Blob | a text box | `F=<text>` | as typed (Blob: lower-case hex) |

The rule for a checkbox, stated as a contract in the pure crate: `cascabel_admin::unchecked_boxes`
returns exactly the editable checkbox fields whose key was not sent (proved, `≡
specs.unchecked_from`), and the shell adds `F=false` for each of those before the changeset
casts the form. So the decoded value of a checkbox field is true exactly when its key was sent
once with `true` (`on`/`1` also read as true, as `db_schema::parse_field` reads them), false
when its key is missing. **Every key is still read at most once**: a key sent twice is `422
duplicate` for every field, checkboxes included (no rendered form sends one twice).

Consequences you should know:

- A POST to a create or edit route is a whole form. Leaving a checkbox's key out sets it to
  false, even on edit and even when its default is true. Leaving out any other field keeps
  the row's value (edit) or the default (create), as before.
- A reference (Ref field) must name a row of the signed-in user's account. A row of another
  account is refused exactly like a missing one (`422 missing_ref` beside the field). An
  editable Ref field must point at an entity of the back office, or `Admin::new` refuses the
  declaration (`admin.unscoped_ref`): only those entities have a known account column.
  Global reference data (currencies, countries: rows of no account) is declared with
  `AdminDecl::new().global("currency")`; a Ref to it is then checked for existence only.
  `.global` is refused for an entity with a field named like any back-office account column
  (`admin.global_has_tenant`), for a back-office entity (`admin.global_scoped`) and for an
  unknown one (`admin.unknown_entity`). Tested (`backoffice --self-check`, `global_refs`);
  the rule is in the shell, not the proved core.
- `backoffice --self-check` takes the HTML of every generated form (create, edit, the `422`
  page's form, delete confirmation, the index page's filter form, bulk selection and bulk
  confirmation), encodes it as a browser does (the successful controls in document order),
  posts it and checks the result; an edit form sent back unchanged changes nothing.
  `examples/live.sh` also has headless Chromium click Save on the create and edit forms.

## Defaults you cannot switch off silently

- An entity is read-only until you say `editable`, `creatable`, `deletable` or add a bulk action.
- An unmarked field appears nowhere; it is shown only if listed, `detail`ed or editable.
- Every admin route needs an `admin_*` rule; an ordinary `view` grant never opens it.
- Audit rows hold changed field *names*; values only for plain fields in `audit_values`.
- Every POST is same-origin checked by the router; every row read or write is in the account
  of the signed-in user (another account's row is 404, the bytes of a missing one).

## What is refused, and how it looks

At start-up `Admin::new` returns every problem at once (`AdminError`, with `code()`):

| Code | When |
|---|---|
| `admin.not_editable` | a secret, derived or tenant field in `editable` (or a bulk change of one: `admin.bad_bulk_field`) |
| `admin.hidden_field` | a secret or tenant field listed, filtered, sorted or shown |
| `admin.audit_value` | `audit_values` names a personal, secret, derived or tenant field |
| `admin.undeclared_rule` / `admin.undeclared_audit_rule` | the policy lacks the rule an operation needs |
| `admin.duplicate_op`, `admin.no_view` | two operations make one route; no index |
| `admin.unknown_entity`, `admin.unknown_field`, `admin.conflicting_kind`, `admin.bad_tenant_field` | names that do not match the schema |
| `admin.unscoped_ref` | an editable Ref field whose target entity is not in the back office (its rows' account is unknown, so a written reference could not be checked) |
| `admin.global_has_tenant`, `admin.global_scoped` | `.global(entity)` on an entity with an account column, or on an entity of the back office |
| `admin.create_missing_field`, `admin.bad_bulk_value`, `admin.no_audit_entity`, `admin.reserved_name` | a create form that cannot make a valid row; a bulk value the field refuses; `audit_entity()` missing; entity named `audit`/`bulk`; a `filter` field named `bulk` or `ids` |
| `lists.decl.not_sortable`, `lists.decl.not_filterable`, `lists.decl.reserved_name`, `lists.decl.no_columns`, ... | `cascabel_lists` refused the index page's list: a `sort` field that is nullable, Real or Blob (keyset pages need a total order); a `filter` on a Real or Blob field, or on a field named `q`, `sort`, `size`, `after`, `page` or `id`; no `list`ed field |
| `admin.list_mismatch` | the finished list permits other fields than the plan (a bug in the adapter; never expected) |

Example messages: `admin.not_editable: project api_token`, `lists.decl.not_sortable: ticket.due`.

At compile time (each in `broken/`, refused by `check-with-rattle.sh`):

| You write | The compiler says |
|---|---|
| `AdminPlan { declared: .., routes, .. }` | `` `AdminPlan` has no visible field `declared` `` |
| `secure_builder.page("/admin/x", f)` | `` `SecureBuilder<u32>` has no method `page` in scope `` |
| `entity_decl.account` (building one without tenancy) | `` `EntityDecl` has no visible field `account` `` |
| `admin.store` (reaching rows around the pages) | `` `&Admin<MemBackend>` has no visible field `store` `` |
| `AdminRoute0 { route: .., rule: .. }` (a link to a page the back office does not mount) | `` `AdminRoute0` has no visible field `route` `` |
| `row_route.href()` (a row link without the row) | `this call takes 1 argument, but has 0` |

At run time: an index or audit query that `cascabel_lists::parse` refuses is `400` with
`lists.query_invalid:` and every issue's code (`lists.query.unknown_param` for an undeclared,
hidden or secret filter key, `lists.query.malformed` for a sort on one, `lists.query.out_of_range`
for `size=1000` or `page=0`, `lists.query.not_allowed` for an enum value it lacks,
`lists.query.duplicate_param`); a changed `after=` cursor is `400 lists.bad_cursor`; a
malformed selection is `400 admin.bad_selection`; the export answers the same refusals as JSON
(`{"code":"lists.query_invalid","issues":[..]}`). A form field outside the editable set is
`422` `not_allowed`; validation failures are `422` with the issue code beside the field (a
repeated key `duplicate`; a reference to a missing row, or to a row of another account,
`missing_ref`). A delete or bulk action the database refuses is the page again with the
reason, never a `500`: `409` with `still_referenced: other rows refer to this one; change or
delete them first` when another row still refers to the row, `422` with the issue code for
any other constraint (nothing is changed; a bulk action stays all-or-nothing). Pressing a bulk
button with no row ticked shows "Select the rows to ... first." and nothing to confirm.

## What is proved, tested, trusted

| Claim | Status |
|---|---|
| No secret/derived/tenant field is editable; no secret/tenant field is shown, listed, filtered or sorted; audited values are plain fields only; every operation and the audit page name a declared rule; every planned route carries a declared rule; an index page's list shape (columns, filters, sorts, hidden) is exactly the fields the plan allows for each; the checkboxes a submitted form reads as false are exactly the editable checkbox fields whose key was not sent (`unchecked_boxes`) | **proved** (`bazel build //admin:cascabel_admin`, exit 0, no axioms, nothing unproved; 20 planted bugs refused). See `PROOF-STATUS.md` |
| The list's statement filters on `account = <signed-in account>` first; every parsed query's page size is 1..the declared maximum (100 here); keyset pages neither overlap nor skip; CSV quoting and formula neutralisation; `filter_fields`/`sort_fields` of the declaration | **proved in `cascabel_lists`** (see `../lists/PROOF-STATUS.md`) |
| The declared list permits exactly the shape (`filter_fields == shape.filters`, `sort_fields == shape.sorts`, shown columns == `shape.columns`) | **checked at start-up** by the shell (both sides proved; the comparison is Rust dialect), tested |
| Each route gets its operation's pages; registration uses the route's rule; object checks (404/403); account scoping; audit row in the same transaction; forms and validation; every generated form, encoded as a browser does, is accepted; a reference names a row of the account; a referenced row's delete is 409; list refusals and keyset pages through the router; the export; describe output | **tested**: `admin_check` (44), `backoffice --self-check` (246, with `typed_routes`: every declared page's typed route is a mounted GET the router answers, an undeclared or global entity gets none), `examples/live.sh` (38 over a real socket, one of them the 10 checks of headless Chromium) |
| The form's value of a sent key (`db_schema::parse_field`), a repeated key refused (`Changeset::cast_form`) | `db_schema` (proved / tested there) |
| `authorize` decides correctly; `Allowed` cannot be forged | proved in `authz/` |
| Rattle, AnTT, the server shell, `db_runtime` transactions, the policy table parse (seam) | trusted |

## Do not

- Do not keep your own handle to the admin's `Db` for admin data; the store is the only path.
- Do not give a bulk action a name that is a page word (`new`) or reuse a name across actions.
- Do not mark a field `personal` and list it in `audit_values`; the plan refuses it on purpose.
- Do not register admin-like pages yourself with `public_*`; add an operation to the declaration.
- Do not build your own list or export for an admin entity: the index page's list is derived
  from the declaration; change the declaration (`list`, `filter`, `sort`, `exportable`).
- Do not name a filterable field `bulk` or `ids` (the index page's own keys).
- Do not post a partial edit form and expect an omitted checkbox to keep its value: a missing
  checkbox key is false. Send the whole form, as the browser does.
- Do not rely on owner-only (`Who::Owner`) grants for admin pages: admin routes are checked on
  the collection first, where there is no owner, so only role or member grants open them.
