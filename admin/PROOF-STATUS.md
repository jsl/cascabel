# cascabel_admin: proof status

`admin/src/lib.rt` is plain Rattle (740 lines). All 34 of its functions are `#[total]`; 29
carry `ensures` clauses against `admin/specs/Lib.antt` (158 lines), and `AdminPlan` has a ghost
invariant. The answers are in `admin/proofs/` (three files, 135 lines: loop invariants and two
lemmas), with no axioms, no postulates, no holes and nothing marked unproved. The Rust-dialect
shell `admin/web/` (`cascabel_admin_web`) and the example are not proved; they are tested.

Since branch `lane/seam-admin-lists`, the back office has no list code of its own: each index
page, its CSV export and the audit page are `cascabel_lists` lists (see "The seam with lists"
below). `page_size`, `page_offset`, `sortable` and `filterable` were removed from this crate;
what they proved is now proved by `list_shape` here and by `cascabel_lists` (page sizes).

## What the checker accepted

From the worktree (its `MODULE.bazel` and `.bazelrc.user`), on 2026-12-19:

```
bazel run //admin:cascabel_admin.dev -- --threads 8
  cascabel_admin passes its trial, given --threads 8. Only a build checks the rest, and gives a verdict.
bazel build //admin:cascabel_admin
  INFO: Build completed successfully                       (exit 0)
tools/agent/check admin --planted --write-status
  verify: 1 of 1 targets proved; planted: 20 of 20 planted bugs refused by the verified build
```

| Function | Proved (checked by `bazel build`) |
|---|---|
| `shown_kind`, `editable_kind` | `≡ specs.shown_kind` (plain, personal, derived) and `≡ specs.editable_kind` (plain, personal). |
| `field_ok`, `fields_ok` | `≡ specs.field_ok`/`fields_ok`: a known kind; listed, filtered, sorted or shown only if the kind may be shown; editable only if the kind may be edited; values audited only for plain fields. |
| `editable_at` | `≡ specs.use_at specs.edit_use fields f`: false past the end. |
| `declared_pair`, `declared_in`, `all_declared` | `≡` the specs: a rule is declared exactly when some declared pair has its resource and action. |
| `is_bulk`, `op_ok`, `all_ops_ok`, `ops_declared`, `clash`, `count_clashes`, `ops_unique`, `has_view`, `ops_ok` | `≡` the specs: a known code (0..=6, 6 is the export), declared rule on the entity's resource, a bulk change's field editable; bulk actions (4, 5 only) clash by action name, any other operation with itself; one is View. `count_clashes` cannot overflow (at most 32 operations). |
| `entity_ok`, `entities_ok` | `≡` the specs, with the size limits (64 entities, 256 fields, 32 operations). |
| `push_op_routes` | If `out` held only declared rules and the operation's rule is declared, it still does. |
| `derive_routes` | Requires every operation's rule and the audit rule declared; ensures every route's rule is declared (`specs.all_declared`). |
| `plan` | `Ok p` → `entities_ok`, `all_declared p.routes`, the audit rule declared, and `p` holds exactly the given entities, declarations and audit rule. `Err` → `entities_ok` is false or the audit rule is undeclared (so it refuses only what is wrong). |
| `AdminPlan` (ghost) | Every `AdminPlan` that exists satisfies `entities_ok × audit declared × all_declared routes`. Only `plan` constructs one (fields private; `broken/forge_plan.rs`). |
| `AdminPlan::routes`, `audit`, `entities`, `declared` | Return the plan's fields, with the invariant restated (`all_declared`, audit declared). |
| `list_shape` | Four exact equalities: `columns ≡ specs.indices specs.list_use fields` (listed and of a kind that may be shown), `filters ≡ specs.indices specs.filter_use fields`, `sorts ≡ specs.indices specs.sort_use fields`, `hidden ≡ specs.indices specs.hidden_use fields` (secret and tenant). `specs.indices p fs` is the list of the indices of the fields with `p`, in field order. So an index page's list can show, filter or sort only what the plan allows, and hides exactly what may never be shown. |

Also proved, with no `ensures` (the build proves every `#[total]` function free of bounds,
overflow and non-termination errors): `op_pages`, `issues`, `field_issues`, `op_issues`,
`PlanError::code`.

| `is_sent` | `≡ specs.mem sent f`: whether a submitted key named field `f`. |
| `unchecked_boxes` | `≡ specs.unchecked_from 0 fields sent`: the indices, in field order, of the fields that are marked `checkbox`, editable and of an editable kind (`specs.box_use`) and whose index is not in `sent`. So a box whose key was sent is never filled in (its own value is cast, and a second copy of its key is still refused as `duplicate`), and no field that is not an editable checkbox ever gains a value. |

## Submitted forms: the checkbox rule (since branch `lane/admin-checkbox`)

The forms used to render a hidden `F=false` before each Bool checkbox, so a browser sent
`F=false&F=true` for a checked box and `Changeset::cast_form` refused the repeated key (`422
duplicate`): every create form with a checked Bool failed in a real browser. Admin's checks
posted hand-written bodies with one value and never saw it. The fix keeps the strict rule
(a repeated key is refused, for every field) and drops the twin: a non-null Bool is one
checkbox, and a missing key is read as false. Which fields that is, is the proved
`unchecked_boxes` above; the shell (`pages::decoded_form`) adds `F=false` for exactly those,
then casts. What is proved and what is not:

| Step | Status |
|---|---|
| Which boxes are read as false (exactly the editable checkbox fields whose key was not sent) | **proved** here (`unchecked_boxes`, `is_sent`; 4 planted bugs) |
| The shell marks `checkbox` for exactly the editable non-null Bool fields, renders each as one `<input type=checkbox value=true>`, renders a nullable Bool as a select | tested (`backoffice --self-check`; `examples/live.sh` in Chromium) |
| The value of a sent key (`true`/`on`/`1`, `false`/`off`/`0`), a repeated key refused | `db_schema::parse_field` (proved there) and `Changeset::cast_form` (tested there) |
| Rendering and decoding agree for every generated form | tested: the self-check scans the HTML each page renders (create, edit, the 422 page, delete confirmation, filter, bulk selection and confirmation), encodes it as HTML's form submission does, posts it; an unchanged edit form changes nothing. A mutant that puts the hidden twin back fails 21 of those checks and the Chromium submit |

## The seam with lists (`admin/web/src/lists.rs`)

The earlier seam ("their query shapes don't match") came down to five differences, each
resolved without a special case for admin:

| Difference | Resolution |
|---|---|
| Admin's index shows a *chosen, ordered* subset of fields, but may filter or sort fields that are not columns; lists showed every non-hidden field and could filter only those | `cascabel_lists` gained `ListBuilder::columns(&[..])` (general: exactly these columns, in this order; other non-hidden fields stay filterable and sortable; `columns(&[])` is refused) |
| Admin paged by offset with its own proved `page_size`/`page_offset` (pages up to 1,000,000) | the index uses lists' keyset pages (sealed cursor; `page=` up to 10,000 still works); lists now proves its page sizes (ghost invariants on `ListDecl` and `ListQuery`, `parse` keeps `size ≤ max_size`), which replaces admin's `page_size` |
| Admin's own query keys `bulk`/`ids` (a bulk confirmation) | taken out before `cascabel_lists::parse` reads the rest (`split_selection`); a filterable field with one of those names is refused (`admin.reserved_name`) |
| Admin allowed sorting a nullable field and filtering Real/Blob fields; lists refuses both (keyset pages need a total order) | admin now reports lists' refusal at start-up (`lists.decl.not_sortable`, ...); no example declaration used either |
| Admin had its own error codes `list.*` | the index answers lists' codes (`lists.query.*`, `lists.bad_cursor`) |

`lists::declare` builds the declaration from `list_shape` (proved above), with the account
column as the list's tenant column (so `cascabel_lists::statement` proves the statement filters
on the signed-in account first), then compares the finished declaration's `filter_fields()` and
`sort_fields()` (proved in `cascabel_lists` to be the columns' flags) and shown columns with the
shape, and refuses the start-up on any difference (`admin.list_mismatch`). That comparison is
Rust dialect: tested, not proved.

## Planted bugs: the build must refuse each

`admin/planted.json`, run by `tools/agent/check admin --planted --write-status` on 2026-12-19
(each applied to a copy under `build/agent-planted/`, built with `bazel build`):

```
refused  field_ok forgets that only some kinds are editable              field_ok: goal returns
refused  editable_kind lets derived fields be edited                     editable_kind: goal returns
refused  shown_kind lets secret fields be shown                          shown_kind: goal returns
refused  field_ok audits personal values too                             field_ok: goal returns
refused  plan skips the entity checks                                    plan: goal derive_routes-routes-requires
refused  push_op_routes puts the rule on resource 0                      push_op_routes: goal returns
refused  derive_routes guards the audit page with action 0               derive_routes: goal returns
refused  declared_pair compares resources only                           declared_pair: goal returns-then-resource-resource
refused  has_view says yes by default                                    has_view: goal returns
refused  list_shape lists a column whatever its kind                     list_shape: goal loop-u-preserved
refused  list_shape lets a list filter a secret or tenant field          list_shape: goal loop-u-preserved
refused  list_shape lets a list sort on a field not declared sortable    list_shape: goal loop-u-preserved
refused  list_shape hides nothing                                        list_shape: goal loop-u-preserved
refused  list_shape never advances the field index                       list_shape: goal loop-u-preserved
refused  is_bulk counts the export as a bulk action                      is_bulk: goal returns
refused  op_ok accepts an operation code past the export                 op_ok: goal returns
refused  unchecked_boxes fills a box whose key was sent (...sent twice)  unchecked_boxes: goal loop-u-preserved
refused  unchecked_boxes fills a box that is not editable                unchecked_boxes: goal loop-u-preserved
refused  unchecked_boxes gives false to fields that are not checkboxes   unchecked_boxes: goal loop-u-preserved
refused  is_sent says yes by default                                     is_sent: goal returns
20 of 20 planted bugs refused by the verified build
```

The two planted bugs of the removed `page_size`/`page_offset` have their counterparts in
`lists/planted.json` ("parse accepts size=0", "finish accepts a default page size of 0",
"parse bounds the size by 500, not by the declared maximum").

## Open (honest boundary)

- **The route mapping is tested, not proved.** `derive_routes` is proved to put only declared
  rules on routes, and `push_op_routes` to keep that; that each operation yields exactly its
  pages, carrying *its own* rule (not another declared one), and that every operation gets a
  route, is checked by `admin_check` against an independent recomputation, not by a theorem.
  A functional spec of the route list needs struct construction in specs, which clauses
  cannot write (RATTLE-FINDINGS §9.2); a `routes_match` check with index lemmas would close it.
- **The shape-to-declaration step is checked at start-up, not proved**: both sides are proved
  (`list_shape` here, `filter_fields`/`sort_fields` in lists), the equality is compared by the
  shell. That `cascabel_lists::parse` accepts a filter key only for a column with `filter` set
  is tested in lists (not a theorem there).
- **What a delete cascades is not audited.** A Ref declared `on_delete: Cascade` or `SetNull`
  lets the database delete or change referring rows when the admin deletes a row; those rows
  get no audit entry (only the deleted row does). A `Restrict` reference is refused with `409`.
- **References written before this branch** are not re-checked: an edit checks a Ref field's
  account only when the edit changes it.
- **Determinism** holds because `plan` is a pure, total function (no IO, clock, randomness or
  hashing); it is not stated as a separate theorem. `admin_check` plans twice and compares.

## Tested, not proved

- `admin_check` (`admin/tests/self_check.rs`, Rust dialect, so with bounds and overflow
  checks): 44 checks (with `unchecked_boxes` against a reference on 3,200 two-field forms). `field_ok` against an independently written reference on all 448
  kind/flag combinations; `list_shape` against a reference on 1,600 two-field entities; the
  route mapping (with the export); every refusal code; all problems reported in order.
- `backoffice --self-check` (`admin/examples/backoffice`): 246 checks through `router.handle`
  (83 of them the `typed_routes` group, see "Typed routes" above):
  every generated form submitted from its own rendered HTML (see "Submitted forms" above;
  the `task` entity has Bool, nullable Bool, Int, nullable Int, Text, Enum and Ref fields), a
  reference to another account's row refused like a missing one, deleting a referenced
  project `409`, a key sent twice `422 duplicate`, the bulk button with no row ticked,
  member refused (403) on every admin page and POST, no session 303 to `/login`, create, edit
  (audit names and plain values only, no personal value, no row when nothing changed), 422 for
  invalid input and for a secret or tenant field in the form, cross-site POST refused,
  another account's row 404 with the bytes of a missing one (GET, edit, delete, bulk), a
  seeded secret never shown on any page or in the audit log, bulk confirmation and bulk
  actions all-or-nothing, 13 list refusals with their lists codes, "any of" filters, sort
  links, keyset pages of one row followed to the end (each row once), a forged cursor, the CSV
  export (columns, filters, account, member refused, not exportable), the per-account audit
  page, `describe()`/`describe_json()`, and 25 declarations refused with their codes
  (including lists' `not_sortable`, `not_filterable`, `reserved_name`, `no_columns`, and
  `admin.unscoped_ref`); and `global_refs`: `.global("currency")` accepted, refused for an
  entity with an account column (`admin.global_has_tenant`), a back-office entity
  (`admin.global_scoped`) and an unknown one, plus writes of a Ref to the global row from two
  accounts (`303`) and to a missing row (`422 missing_ref`). The `.global` rule is in the
  shell (tested), not the proved core. CSRF: every form the self-check posts carries the
  session's token as its first field (inserted by the router), and `live.sh`/`browser_submit.js`
  check a missing, foreign or tampered token is `403` and changes nothing.
- `examples/live.sh` (curl, real socket; `PORTS="4817 4820"` in this lane): 38 checks of the
  same over HTTP, including keyset pages, a forged cursor, the export, a task form with two
  boxes checked as a browser encodes it, a referenced project's delete (`409`), plus no session
  key, cursor key or password in any response or the server log; and `browser_submit.js`:
  headless Chromium (Playwright's headless shell, found as `live-with-rattle.sh` finds it)
  signs in through the login form and clicks Save on the generated create and edit forms
  (10 checks, counted as one). `SKIP_BROWSER=1`, or no Chromium, skips that part and says so.
- `broken/`: 6 must-not-compile demos, each refused with exactly one expected error
  (`// expect:` headers, run by `tools/agent/check`).

## Typed routes an app links to (GAP-19, branch `lane/admin-routes`)

`Admin::route(entity, EntityPage)`, `Admin::row_route(entity, RowPage)` and
`Admin::audit_route()` (`admin/web/src/routes.rs`) give `AdminRoute0` / `AdminRoute1<u64 id>`
values with `href()`. Every admin path (the patterns `register` mounts, the back office's own
links and form actions, these routes) is built by the same `cascabel::Route0`/`Route1`
constructors; no path string is formatted or pushed segment by segment by hand. `register`
still hands the router the pattern *string* those constructors derive (`Route0::pattern()`),
not the typed route value itself: the string is derived, not hand-built, but the router
cannot tell the two apart, so agreement is tested (below), not enforced by types.

| Claim | Status |
|---|---|
| Only `Admin::route`/`row_route`/`audit_route` make an `AdminRoute0`/`AdminRoute1`; a row page's link cannot be made without the id | **enforced by types** (private fields; `broken/forge_admin_route.rs`, `broken/row_link_without_id.rs` refused) |
| A route is returned exactly for the pages the plan derives (which `register` mounts); an undeclared entity, a `global` entity and a page the entity lacks give `None`; each returned route is a registered GET with its rule that the router answers; every mounted admin GET has a typed route | **tested** (`backoffice --self-check`, `typed_routes`: two tenant-scoped entities, and a tenant-scoped entity beside a `global` one; 4 planted bugs in `check-with-rattle.sh`, each refused by the self-check: `register` dropping the export page, `route` ignoring the page asked, an unknown entity falling back to the first, the audit route naming another pattern) |
| A name that is not a literal path segment cannot reach `Route0::lit` (which would panic) | **checked at start-up** (`admin.reserved_name`; schema identifiers always pass), not proved |

None of this is proved: it lives in the Rust-dialect shell, which has no contracts of its own.
The proved core (`cascabel_admin::plan`) is unchanged. `bazel build //admin:cascabel_admin
//admin/web:cascabel_admin_web` (verified) still passes with the change (2026-12-19), which for
the shell means it type-checks under the verified pipeline, not that these claims are theorems.

## Trusted

- The Rattle compiler and checker, and AnTT.
- The shell `admin/web/` (Rust dialect): name resolution, page handlers, the object check it
  makes with the proved `cascabel_authz::authorize`, the store's transactions over
  `db_runtime`, rendering, the shape/declaration comparison. Tested as above.
- `cascabel_lists_web` (Rust dialect: `fetch`, `export_csv`, `pager`), tested in lists.
- The parse of `PolicyDecl::table()` for the declared rules (a seam until `PolicyDecl` exposes
  its declarations).
- `db_runtime::Db::transaction` committing a change and its audit row atomically.

## Reproduce

```
cd $CASCABEL_ROOT                    # any checkout with MODULE.bazel
bazel run //admin:cascabel_admin.dev -- --threads 8
bazel build //admin:cascabel_admin
tools/agent/check admin --planted --write-status        # build, self-checks, demos, verify, planted -> status.json
OUT=$CASCABEL_AGENT_OUT PORTS="4817 4820" admin/examples/live.sh   # after a check built backoffice
```
