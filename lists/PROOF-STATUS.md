# cascabel_lists: proof status

`lists/src/*.rt` (decl, query, plan, text, csv, error, format, agg) is plain Rattle. It
depends on `cascabel_money` and `cascabel_civil` (both proved crates) for the text of declared
money, fixed-point and date formats. The verified build checks 197 functions (`status.json`),
four types with ghost invariants (`ListDecl`, `ListQuery`, `AggDecl`, `AggQuery`), and the
contracts below. The specs are in `lists/specs/Lib.antt`. The answers are in `lists/proofs/`:
four files, 207 lines, with no axioms, no postulates, no holes, and nothing marked unproved.
`lists/web/src/*.rs` (tables, pager, CSV download, lookups, aggregate pages, describe) is Rust
dialect: it is tested, not proved.

## Joined columns, formats and aggregates (GAP-20, GAP-24)

Run from this worktree (`$CASCABEL_ROOT`, its `MODULE.bazel` and an untracked
`.bazelrc.user` with `common --override_module=rattle=$RATTLE_CHECKOUT`), on
2026-12-19, at commit `fb55d3e` (after the review fixes below; the first run, at `53658c1`,
proved 185 of 185 with 25 planted bugs):

```
tools/agent/check lists --planted --write-status --md --bazel-shutdown
  verify: 1 of 1 targets proved; planted: 26 of 26 planted bugs refused by the verified build
  cascabel_lists: proved, 197 of 197, no axioms, no unproved modules
```

`tools/agent/check lists --planted --write-status` ran again on 2026-12-31, on commit `033ba6b`,
and wrote today's `status.json`: the same 197 items proved, 26 of 26 planted bugs and 9 of 9 demos
refused, 127,147 checks, 0 failed. The run at `fb55d3e` counted 127,141: `lists_check` made
97,206 checks then and makes 97,212 now.

Review fixes in that build (each has a regression check in `lists_columns_check`; tested, the
proofs cover only totality, bounds and overflow of the new code):

- Money and fixed text is exact for every i64. Up to 18 digits it is `Decimal::format`'s
  (proved in `cascabel_money`); a 19-digit value is written by `format::wide_text` in the same
  grammar. Before, such a value fell back to bare minor units (`1000000000000000000` for 10^18
  cents), which read 100 times too large. Checked against an i128 oracle on 20,000 random values
  per format and 6 scales, and on fixed cases at i64::MIN and i64::MAX.
- `Grouping` (the fold) remembers the aggregate's name, base list, groups and sums, and refuses a
  row through a declaration of any other shape; `added` refuses vectors of different lengths.
  Before, two aggregates with the same name and different sums could be mixed, and the totals
  silently lost a sum.
- Grouping is no longer quadratic in descending key order: new groups go to a small sorted
  buffer (`FRESH_GROUPS` = 256) merged into the sorted groups when full. Checked: 100,000
  distinct keys in descending order group in about the time of ascending order (a timing
  check, at most 4x ascending + 0.5 s). The shell's join lookup for group keys now sorts and
  deduplicates ids instead of a linear `contains` per key.
- A label must be one line (no control characters; `finish` refuses it with
  `lists.decl.format_kind`), and the review table escapes `|` and `\` in declared text
  (`md_cell`), so a label cannot break or forge a review-table row.

What that build proves of the new code:

| Function | Proved (checked by `bazel build`) |
|---|---|
| everything in `format.rt`, `agg.rt`, the new parts of `decl.rt` and `plan.rt` | No index out of bounds, no arithmetic overflow, every loop ends (`#[total]`). `format_value` is total: every value gives a text. |
| `lookup_statement` (`scoped`) | `Ok s`, a join whose list has tenant column `f`, and a tenant `t` imply `s.filter ≡ And (field f = t.account ∷ _)`: the lookup of a joined column carries the tenant comparison of the list it reads through, first. |
| `lookup_statement` (`required`) | `Ok s` and a join whose list has a tenant column imply the tenant given is not `None`: a joined column of a scoped list is never read without a tenant. |
| `Join` accessors | Each returns its field (`tenant`, `entity`, `ref_field`, `field`); the proofs above use `tenant`. |
| `AggDecl` (ghost) | `1 ≤ default_size ≤ max_size ≤ 500` for every aggregate: `AggBuilder::finish`, the only constructor, refuses anything else. `default_size()` and `max_size()` restate it. |
| `AggQuery` (ghost) | `1 ≤ size ≤ 500` for every aggregate query (`parse_agg`, `with_page`, `first`); `size()` restates it. |
| `parse_agg` (`sized`) | `Ok q → 1 ≤ q.size ≤ decl.max_size` (loop invariants in `proofs/Invariants.antt`). |
| `in_range` | `Ok n → 1 ≤ n ≤ bound`. |
| `Groups::page` | Its slice is in range (no index past the last group), checked as part of totality. |
| `wide_text`, `pow10`, `u64_text`, `Grouping::add`, `merge` | No index out of bounds, no overflow, no division by zero, every loop ends (`#[total]`). The planted bug `pow10 multiplies unchecked` is refused. |

What is **not** proved, and why:

- **A joined cell never shows a row the caller could not read directly.** Proved: the lookup
  statement is `And [tenant = account, id IN ..]` with the tenant comparison of the list the
  join reads through. Enforced by `finish` (tested): that list shows the field, and is scoped
  exactly when this list is. Trusted: `db_query` renders the filter faithfully (as for every
  list statement). Tested: the shell keeps only rows whose id it asked for.
- **Totals are the sums of the groups.** `Grouping` has private fields and only `add` changes
  it, updating a group and the totals together or not at all, and refusing a row through a
  declaration of another shape (name, base list, groups, sums), so every group and the totals
  keep one sum per declared sum; `Groups` is made only by `Grouping::finish` (enforced by types
  and by the code's shape). No contract states it; `lists_columns_check` checks it on every
  aggregate, on 3,000 random rows, on 100,000 rows in either key order, and for two
  same-named aggregates of different shapes.
- **Aggregate pages equal a brute-force grouping; totals equal the row list's count.** Tested,
  not proved (memory and SQLite).
- **The texts of formats.** Totality and no overflow are proved; that `150.00 USD` is the right
  text for 15000 is tested (`format_checks`) on top of `Decimal::format` and `format_date`, which
  their own crates prove against their specs. `wide_text` (19-digit values) has no functional
  contract; it is tested against an i128 oracle.
- `group_key`, `key_cmp`, `value_cmp`, `locate` (binary search, at most 64 halvings) have no
  functional contract; their order is tested (groups strictly increasing, pages joined = all).
- The checker's lint notes that `parse_agg`'s only contract bounds its output (`sized`); what
  it parses is tested (`parse_agg(print_agg(q)) ≡ q` on 5,000 random queries).

Planted bugs added (each must be refused by the verified build; all were):

```
refused  lookup_statement leaves the tenant comparison out           plan-lookup_statement: goal drop-value-ends-2
refused  lookup_statement puts id IN before the tenant comparison    plan-lookup_statement: goal returns-clause-scoped
refused  lookup_statement joins the conditions with OR               plan-lookup_statement: goal returns-clause-scoped
refused  lookup_statement reads a scoped list without a tenant       plan-lookup_statement: goal returns-clause-required
refused  AggBuilder::finish accepts a default page size of 0         agg-impl-AggBuilder-finish: goal invariant_of-result
refused  parse_agg bounds the size by 500, not by the declared max   agg-parse_agg: goal loop-pair-preserved
refused  in_range accepts 0                                          agg-in_range: goal returns
refused  Groups::page indexes past the last group                    agg-impl-Groups-page: goal index-requires
refused  push_digit adds an unbounded byte to '0'                    format-push_digit: goal overflow_add-d
refused  pow10 multiplies unchecked                                   (fb55d3e run: 26 of 26 refused)
```

The first is refused by a drop goal (the tenant comparison is made and then not used), as
its `base_filter` twin is; with the value used elsewhere, `returns-clause-scoped` refuses it.

Tested by `lists_columns_check` (`tests/columns_check.rs`), 29,919 checks on the in-memory
backend at 1,500 entries, 33,779 with SQLite joined (`check-with-rattle.sh`, 2026-12-19):
fixed cases for every format and 20,000 random values per format (total, never empty for an
Int; week buckets start on a Monday); every new `DeclCode`; lookup statements (tenant first,
refusals, bound parameters); two accounts with cross-account Refs planted in the store, every
joined cell of every page equal to brute force and those Refs shown empty, every statement
the shell issued for a scoped entity carrying the caller's tenant comparison first (3,257
statements per backend); aggregates for 4 queries x 3 page sizes x 2 aggregates x 2 accounts
equal to brute force, totals equal to the row list's count, CSV equal to the table; the row
bound and the missing tenant refused; overflow refused with nothing changed. The report
example (`examples/report.rs --self-check`, 11 checks) runs it all through the router.

## What the checker accepted before GAP-20/24 (all of it re-proved by the build above)

Run from the worktree `$CASCABEL_ROOT` (its `MODULE.bazel` and
`.bazelrc.user`), on 2026-12-19:

```
bazel run //lists:cascabel_lists.dev -- --threads 8
  cascabel_lists passes its trial, given --threads 8. Only a build checks the rest, and gives a verdict.
bazel build //lists:cascabel_lists
  INFO: Build completed successfully          (exit 0)
tools/agent/check lists --planted --write-status
  verify: 1 of 1 targets proved; planted: 16 of 16 planted bugs refused by the verified build
```

| Function | Proved (checked by `bazel build`) |
|---|---|
| every function in `src/*.rt` | No index out of bounds, no arithmetic overflow, every loop ends (`#[total]`). |
| `tenant_filter` | `Some g → specs.is_tenant_cmp g field account`, which means `g` is `Cmp(Field field, Eq, Int account)`. An account above i64::MAX gives `None`, and the caller refuses with `lists.tenant_out_of_range`. |
| `base_filter` | `Ok ps`, together with a declared tenant field `f` and a tenant `t`, implies that the head of `ps` is `field f = t.account`. The loop invariants are in `proofs/Invariants.antt`. |
| `statement` | `Ok s`, together with a declared tenant field `f` and a tenant `t`, implies `s.filter ≡ And (field f = t.account ∷ _)`. Every statement for a tenant list carries the tenant filter as its first conjunct. |
| `like_escape` | `≡ specs.like_escape`: `\`, `%` and `_` are each prefixed by `\`, and nothing else changes. |
| `is_formula_start` / `neutralise` | `≡ specs.formula_start` and `≡ specs.neutralise`. The result never starts with `= + - @`, TAB or CR (`specs.safe_start`). |
| `needs_quotes` | `≡ specs.needs_quotes`: the field contains `,`, `"`, CR or LF, or is empty. |
| `push_field` | `out.new ≡ out.old ++ specs.field_text field`. This is the RFC 4180 field: quoted when needed, with `"` doubled. |
| `next_scalar`, `char_start`, `push_utf8` | The UTF-8 helpers of `prefix_upper` stay in range (scalar ≤ 0x10FFFF, and `char_start < end`). |
| `ListDecl` / `ListQuery` accessors | Each returns its field. The tenant proofs use this. |
| `ListDecl` (ghost) | `1 ≤ default_size ≤ max_size ≤ 500` for every declaration: `finish`, the only constructor, refuses anything else (`PageBounds`). `default_size()` and `max_size()` restate it. |
| `ListQuery` (ghost) | `1 ≤ size ≤ 500` for every query (`parse`, `empty`, the `with_*` methods); `size()` restates it. |
| `parse` | `sized`: `Ok q → 1 ≤ q.size ≤ decl.max_size` (the loop invariants over the pairs and the slots are in `proofs/Invariants.antt`). |
| `empty` | Its size is the declaration's default. |
| `ListDecl::filter_fields`, `sort_fields` | `≡ specs.filter_fields columns` / `specs.sort_fields columns`: exactly the fields of the columns marked filterable / sortable, in field order (what `parse` consults). `admin/` compares them with its proved list shape. |

**Keyset paging, over a spec** (`proofs/Keyset.antt`). A snapshot is a list that is strictly
sorted by an order `lt`. The only assumptions about `lt` are irreflexivity and asymmetry.
The next page is `keep (lt c) rows`, where `c` is the last row shown. This is what
`after_filter` asks the store for.

- `K1-after`: `sorted lt (ys ++ c ∷ zs) → keep (lt c) (ys ++ c ∷ zs) ≡ zs`. The rows after the
  last row shown are exactly the rows that follow it.
- `K2-seam`: `(ys ++ [c]) ++ keep (lt c) (ys ++ c ∷ zs) ≡ ys ++ c ∷ zs`. A page plus the next
  page's rows is the snapshot again, so no row appears twice and none is skipped.
- `L1-irreflexive`, `L2-asymmetric`: the `(key, id)` order that `plan.rt` uses (key first,
  then the unique id) satisfies both assumptions.

## Planted bugs: the build must refuse each (the first 16; the 9 new ones are listed above)

`lists/planted.json`, run by `tools/agent/check lists --planted --write-status` on 2026-12-19
(each applied to a copy under `build/agent-planted/`, built with `bazel build`):

```
refused  base_filter leaves the tenant comparison out              plan-base_filter: goal drop-value-ends-2
refused  base_filter puts a condition before the tenant comparison plan-base_filter: goal loop-cond-preserved
refused  tenant_filter compares with >= instead of =               plan-tenant_filter: goal returns
refused  tenant_filter compares the id column                      plan-tenant_filter: goal returns
refused  statement joins the conditions with OR                    plan-statement: goal returns-clause-scoped
refused  like_escape forgets `_`                                   text-like_escape: goal loop-b-preserved
refused  is_formula_start forgets `@`                              csv-is_formula_start: goal returns
refused  needs_quotes forgets CR                                   csv-needs_quotes: goal loop-b-preserved
refused  push_field does not double a quote                        csv-push_field: goal loop-b-preserved
refused  neutralise checks the second byte                         csv-neutralise: goal loop-b-init
refused  finish accepts a default page size of 0                   decl-impl-ListBuilder-finish: goal invariant_of-result
refused  parse bounds the size by 500, not by the declared maximum query-parse: goal loop-pair-preserved-4
refused  parse accepts size=0                                      query-bounded: goal returns
refused  empty ignores the declared default size                   query-empty: goal returns
refused  filter_fields reports the sortable fields                 decl-impl-ListDecl-filter_fields: goal loop-c-preserved
refused  sort_fields skips field 0                                 decl-impl-ListDecl-sort_fields: goal loop-c-preserved
16 of 16 planted bugs refused by the verified build
```

## Tested, not proved

These are checked by `lists_check` (`tests/self_check.rs`) on 3,000 generated rows: 97,212
checks on the in-memory backend (`tools/agent/check lists`); `check-with-rattle.sh` also joins
SQLite (96,437 checks at 1,500 rows on 2026-12-19).

- **The SQL meaning of `after_filter`** (`(key > v) OR (key = v AND id > i)`) is not proved.
  For 18 queries, page sizes 1, 7 and 50, and two accounts, every keyset walk equals a
  brute-force sort-and-slice. The same holds for offset paging: 25,903 pages and 66,744 rows
  per backend. The walk over all pages, an induction on K2, is not written as a theorem.
- **`parse(print(q)) ≡ q`**. Checked on 20,000 random queries: 5,068 were accepted and
  round-tripped, and 14,932 were refused with typed issues.
- **Cursors.** `open_cursor(next_cursor(row))` gives back the row's key. A cursor with a byte
  changed, or one for another order, another list or another key, gives `lists.bad_cursor`.
  The seal is `cascabel_authz::seal` (HMAC-SHA-256, tested in authz).
- **CSV.** A golden file, 20,000 random round trips (`parse_csv(encode(rows))` equals `rows`,
  with text cells neutralised), and `parse_csv` on random bytes: it is total, and every error
  carries an offset.
- **`prefix_upper`.** Checked against `starts_with` on random text, including multi-byte and
  boundary scalars. Search and `FIELD.prefix` use the range `[p, prefix_upper(p))` and never
  SQL text: hostile search text never appears in the generated SQL.
- **The views.** Escaping, sort links, the `rel=next` link, the hidden tenant column, and
  describe as Markdown and as JSON.
- **Declared columns.** `columns(&[..])`: shown in the declared order and only those; a field
  that is not a column is still filterable and sortable; unknown, repeated, hidden, tenant and
  empty column lists refused with their codes; the web shell shows them in order.
- **The back office** (`admin/`) runs every index page, export and audit page through this
  crate: its self-check and live checks exercise `parse`, keyset pages, cursors and `export_csv`
  through a second app.
- **The example** (`examples/notes.rs --self-check`). It follows every Next link through the
  router and downloads the CSV.
- **The back office** still builds and passes its fast check against this crate, once the root
  build table gives `cascabel_lists` its two new dependencies (checked in a scratch copy).

## Trusted

- The Rattle compiler and checker, and AnTT.
- `db_query`'s rendering of `Filter` to SQL, and the in-memory and SQLite backends. These
  are the db lane's crates. The brute-force comparison tests them here.
- The HMAC of `cascabel_authz`.
- `lists/web` and the server shell (Rust dialect).

## Reproduce

```
cd $CASCABEL_ROOT                   # any checkout with MODULE.bazel
bazel run //lists:cascabel_lists.dev -- --threads 8
bazel build //lists:cascabel_lists
tools/agent/check lists --planted --write-status       # build, self-checks, demos, verify, planted -> status.json
                                                       # (needs the root build table entry from crates.txt)
OUT=$CASCABEL_SCRATCH/seam-admin-lists/cwr-lists lists/check-with-rattle.sh   # + SQLite, USAGE block
```
