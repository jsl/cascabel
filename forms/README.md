# cascabel_forms

Forms derived from a cascabel-db schema (DESIGN-SERVER-CALLS.md §8). From one `db_schema::EntityDef`
it derives four things:

- a **plan** (`plan.rt`): widgets, bounds clamped to what the client can check, the closed checks and
  the server-only checks;
- a **typed procedure** (`args_shape`/`result_shape`/`proc_sig`, `glue::form_proc`). The wire record
  is the form's texts. Its hash goes into the island's `procs`;
- a **client island** (`island.rt`). The §8.2 field checks and the closed entity checks are compiled
  to client_expr nodes, as Kleene `(t, f)` pairs, so `client_js` emits JavaScript for them;
- **server glue** (`glue.rs`). It re-validates every call through `Changeset::cast_form` +
  `validate` and maps the issues into the form's slots.

The direction (§8.3) is that whatever the client accepts, the server's `conforms` also accepts.
Nothing here is proved. The evidence is a differential test with real Rattle-built code, under Node,
plus two-tab headless Chromium runs against the Rattle-built board example.

## Layout

| File | Dialect | What |
|---|---|---|
| `src/lib.rt` | plain | the root and re-exports |
| `src/plan.rt` | plain | `plan`, `FormPlan`, the shapes, `proc_name`/`proc_sig`, `code_name`/`message` |
| `src/check.rt` | plain | the reference (`client_issue`, `client_check_fails`, `client_accepts`, `utf8_len`, `is_int_text`, `to_int_text`) and the node compiler (`compile`) |
| `src/island.rt` | plain | `island(plan, sig)`, `empty_model`, `model_from_texts` |
| `src/glue.rs` | Rust | `form_proc`, `validate`, `issues_of`, `issue`, `saved` (all hostile input goes through `Changeset`) |
| `specs/Lib.antt` | AnTT | the spec vocabulary, built on db_schema's own specs |
| `proofs/Sound.antt` | AnTT | `client_sound`, `client_sound_full`, `island_agrees`, all **holes** |
| `proofs/Board.antt` | AnTT | concrete instances on the §9.3 board, by `refl` (no holes) |
| `tests/forms_check.rs` | Rust | the self-check and the reference-vs-server differential. It writes the islands and the cases |
| `tests/island_diff.js` | Node | compiled island JS vs the reference, case by case |
| `tests/board_tabs.{sh,js}` | Node + Chromium | two tabs against the Rattle-built board |
| `check-with-rattle.sh` | | the whole pipeline. It ends in `forms check: all passed` |
| `check-specs.sh` | | `antt check` of specs and proofs, in scratch |
| `../examples/board/src/main.rs` | Rust | the §9.3 board, with `--self-check`, `--page` and serve |

The crate adds no plain-Rattle parser of hostile input. Client texts reach the server as a JSON
record decoded by cascabel's `Codec`, which goes through `cascabel_json`. Per-field parsing is
db_schema's `cast_form`. The plain-Rattle `is_int_text`/`to_int_text` read only the reference's own
inputs. They are not used on requests.

## Status: what ran

All builds used the real Rattle compiler in **unproved** mode
(`$RATTLE_CHECKOUT/build/rattle build --unproved`). Each build says "this build checks no
proof, so no theorem covers it". The builds ran against the **real** sibling crates in this worktree
: client_expr (with `wire.rt`), client_js, cascabel (`server/`) and
client_runtime. (The `SIBLINGS=stub` fallback was removed at integration.) The cascabel-db sources (db_schema, db_query, db_sqlite, db_runtime) were read in
place from `CASCABEL_DB` (default `$CASCABEL_ROOT`). They were not copied or edited.

```
OUT=$CASCABEL_SCRATCH/features/cascabel_forms/check ./forms/check-with-rattle.sh
  card_create hash: 8c3537066294adb3
  card_form island: 261 nodes, 18 fields, 10 messages
  card_form: 23277 cases; client accepted 1760, server accepted 1860; client refused + server accepted: 100 (16+ digit integers 100, wire cap 0, other 0)
  kit_form: 30546 cases; client accepted 2133, server accepted 2538; client refused + server accepted: 405 (16+ digit integers 311, wire cap 94, other 0)
  self-check: all passed (75 checks)
  == node v24.24.0: compiled islands vs the reference
  ok card_form: 23277 cases under the compiled island (1760 fire the call, 382 HTML compared)
  ok kit_form: 30546 cases under the compiled island (2133 fire the call, 501 HTML compared)
  island_diff: all 53823 cases agree
  board self-check: all passed
  forms check: all passed
```

- **Step 3 differential (reference vs Changeset).** For every case, `client_accepts` was compared
  with the server's `cast_form` + `validate`, restricted to the form fields and the closed checks:
  - Client accepted while the server refused: **0** in all 53823 cases. A single such case would
    fail the run.
  - Client refused while the server accepted: every case must have an explained reason, either 16+
    digit integers or the wire cap. "Other" must be 0, and it was.
  - The `kit` entity has 13 fields covering every widget, nullable and non-null. It has 8 checks:
    Len vs Len, negative bounds, a literal beyond `MAX_CLIENT_INT` (so the check is server-only), a
    field outside the form (server-only), and a deep And/Or/Not.
- **Step 5, the 4-way differential.** The cases are the reference, the server's own `step` and
  `render`, the compiled island JS under Node via `client/runtime/src/runtime.js`, and the server's
  accept. For each case, the following must agree:
  - whether the call fires and the reference's verdict;
  - the effects JSON;
  - the model, both directly and after a JSON round trip;
  - the HTML, for every 61st case.
- **Mutation check** (mutant copies of `src` in scratch, built by real Rattle). All four mutants were
  caught:

  | Mutant | `forms_check` exit | `island_diff` exit |
  |---|---|---|
  | text bound loosened | 1 | 0 (reference and island agree with each other) |
  | `≥` compiled as `>` in the island | 1 | 1 (205 cases differ) |
  | Kleene pair collapsed early | 1 | 1 |
  | 16 digits allowed | 1 | 1 |

- **Board, no socket.** `board --self-check` covers these, all through `router.handle`:
  - every route;
  - a `card_create` round trip with `X-Cascabel-Sig`;
  - server re-validation returning every issue (title too_short, priority too_large, the
    `due_after_start` check on the base line);
  - a duplicate title answered by the database as `["title","not_unique",…]`;
  - a missing wire field (422 required) and a foreign Origin (403);
  - a stale hash (409 `{"err":"stale"}`);
  - `card_move`: 404, 422 not_in_enum, 409 conflict and 200;
  - the `cards` event frames seen through `response.stream`'s subscription, and none for refused
    writes;
  - the classic `POST /cards/{id}/move|delete` forms (303, 400, 404);
  - the cursor following the writes.
- **Board over a socket** (port 4731; the server was stopped by its PID afterwards). curl showed:
  - `card_create` 200 `{"ok":{"id":1}}`;
  - a duplicate answered with the server message under `title`;
  - a foreign Origin answered 403;
  - the classic move answered 303;
  - SSE delivered `created` and `moved` frames on `cards`.
- **Two tabs in headless Chromium** (`tests/board_tabs.sh`, port 4732; Playwright's headless shell
  1234, with `CHROME_LIBS` pointing at libnss extracted under client_runtime's scratch). Result:
  `board tabs: 19 passed, 0 failed`. The checks:
  - Submitting the empty form shows the client's messages, and no request is sent.
  - A valid card in tab A gives "Saved", and A's list reloads.
  - Tab B's list shows the card with no input in B.
  - A duplicate title in B shows the database's message under the title.
  - Due-before-start shows the compiled check's message on the base line, with no request.
  - An empty start day passes (unknown holds).
  - A follows B.
- **AnTT** (`./forms/check-specs.sh --no-cache`, standalone `antt` at
  `$RATTLE_CHECKOUT/build/cargo/release/antt`, exit 1 as expected while holes remain):
  - `specs/Lib.antt`: 75 declarations admitted. 1 has a hole: `island_fires`, which needs
    client_expr's spec of `step`.
  - `proofs/Board.antt`: 19 declarations admitted, no holes. These cover:
    - the board plan is well-formed, covers every field, and its check is closed;
    - a good card is accepted and conforms;
    - due-before-start is refused and does not conform;
    - an empty start day is accepted and conforms;
    - 16 digits are refused, while 15 are an integer.

    These are instances on fixed inputs, **not** the theorem.
  - `proofs/Sound.antt`: `client_sound` and `client_sound_full` type-check and are **holes**.
    `island_agrees` is **rejected as depending on an unadmitted declaration** (`island_fires`), so
    its statement is not even type-checked.
- Contracts in `src/*.rt` are written as `DRAFTED CONTRACT, NOT CHECKED` doc comments, not as
  `ensures` clauses, because no Rattle-side bridge from `FormPlan` to the spec types exists yet.

## Conservative differences (§8.3)

What the client accepts, the server's `conforms` accepts. The converse is false on purpose:

| Where | Server | Client | Effect | Measured |
|---|---|---|---|---|
| Integer text | any `i64`, any number of digits | `-?[0-9]{1,15}`, with bounds clamped to `±MAX_CLIENT_INT` (999999999999999) | the client may refuse 16+ digit values; never the reverse | 100 (card) + 311 (kit) cases |
| Text length | UTF-8 bytes | `Utf8Len` (bytes) | equal. `maxlength` = the byte limit is only a typing aid | 0 differences |
| NULL | `""` in a nullable field is Null; a comparison with Null is unknown; unknown passes | the same, as `(t, f)` pairs that hold iff `¬f` | equal | 0 |
| Empty non-null text | `Text("")`, then `min_len` | same | equal | 0 |
| Checkbox | `parse_bool` takes true/false/on/off/1/0 | the island sends only a JSON bool. The reference refuses anything other than "true"/"false" | the client is never looser | 0 |
| Checks touching a field outside the form, or a literal beyond `±MAX_CLIENT_INT` | evaluated (with the insert default or the stored row) | not compiled; listed in `server_only_checks` | outside the theorem; reported into the base line | excluded from the comparison |
| Uniques, references, store rules | at the database | nothing | reported as issues (`not_unique` under the field) or `Conflict` | board self-check, two tabs |
| Whitespace, case | no trimming | none | equal | 0 |
| Wire cap | `Str` capped at 65536 bytes | `too_long` at the cap; a schema limit above it is tightened | the client may refuse > 65536-byte texts the schema allows | 94 (kit `t_big`) |

These are trusted for the browser: client_js/client_runtime's agreement holes (`client/DESIGN.md`
§5.1), and `P.utf8len`, `P.isInt`, `P.toInt` and `JSON.stringify` on well-formed strings.

## Deviations from DESIGN-SERVER-CALLS.md

- **`glue::form_proc(plan, name: &'static str)`** takes the procedure name, and panics if it is not
  `proc_name(plan)`. The design had `form_proc(plan)`. `Procedure::write` needs a `&'static str`, and
  the Rattle std has no `Box::leak`/`String::leak` to make one from the plan.
- **`glue::validate`** moves issues on fields that are not on the form, and issues from server-only
  checks, to the base line (`""`). Field issues are prefixed `"fieldname: message"`. The island has
  no slot for those fields.
- **Board database errors** are mapped through `issues_of` on `DbError::Invalid`. cascabel-db
  already maps a unique violation to `Invalid([Field(0): NotUnique])` via `map_constraint`. There is
  no separate `Constraint(Unique)` arm.
- **Board (changed at integration, see DESIGN-SERVER-CALLS.md §14).** The cuts above were
  restored: the board's list embeds, per card, a `card_edit` island (Update mode, procedure
  `card_update`) and a `card_actions` island that calls `card_move`/`card_delete`; the classic
  `post_pub` move/delete routes were removed. Storage is `MemBackend` by default; with
  `examples/board/build-sqlite.sh` (`--feature board/sqlite`) it is `SqliteBackend::file($BOARD_DB)`.
  `tests/board_tabs.js` grew to 32 checks (move, edit, a taken title in an edit form, delete, across
  two tabs). The lane's results quoted above predate these changes; see the root README for the
  integrated runs.
- **The board serves** with `cascabel::serve(TcpListener::bind(HOST:PORT))`, default
  `127.0.0.1:4731`, because the std has no `env::set_var` to default `PORT` for `cascabel::start`.

## Running

```
OUT=$CASCABEL_SCRATCH/features/cascabel_forms/check ./forms/check-with-rattle.sh   # BOARD=0 skips the board
OUT=$CASCABEL_SCRATCH/features/cascabel_forms/antt  ./forms/check-specs.sh --no-cache
CHROME_LIBS=/path/to/libnss OUT=$CASCABEL_SCRATCH/features/cascabel_forms/check ./forms/tests/board_tabs.sh
PORT=4731 $CASCABEL_SCRATCH/features/cascabel_forms/check/board                    # serve
```

Environment variables:

- `CASCABEL_DB` is the cascabel-db checkout.
- `NODE` is the Node binary. The run fails if Node is missing.
- `RATTLE` is the Rattle compiler.

`OUT` must not be under `/tmp`.
