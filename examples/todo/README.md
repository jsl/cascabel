# Todo example (`examples/todo`)

A minimal "hello world" Cascabel application: a todo list using schema-driven types, SQLite (or in-memory) persistence, typed procedures, WebSocket push, and WebAssembly islands with zero hand-written JavaScript.

## Architecture

- **Schema (`db_schema::EntityDef`)**: one entity `todo` (`title: Text 1..=120`, non-null; `done: Bool default 0`, non-null).
- **Persistence (`db_runtime::Db<Store>`)**: `db_sqlite::MemBackend` by default, or `db_sqlite::SqliteBackend::file($TODO_DB)` (default `todo.sqlite3`) when built with `--feature todo/sqlite --feature db_sqlite/sqlite`.
- **Typed Procedures**:
  - `todo_add` (wired under the plan-derived name `todo_create` via `cascabel_forms::plan` + `glue::form_proc` + `glue::validate`) — creates a todo and publishes `created` on `todos`.
  - `todo_toggle` (`{"id": Int 1..=MAX_INT} -> {}`) — flips `done` and publishes `toggled` on `todos`.
  - `todo_delete` (`{"id": Int 1..=MAX_INT} -> {}`) — deletes a row and publishes `deleted` on `todos`.
- **Push Channel**: `todos` (`Channel<TodoEvent>` with `{id, change}`), served over WebSockets (`fmt=hex`).
- **WebAssembly Client Only (`client_wasm` + `client_shim`)**:
  - `todo_form`: schema-derived create form via `cascabel_forms::island`.
  - `todo_item`: per-item `Done`/`Undo` (`todo_toggle`) and `Delete` (`todo_delete`) buttons.
  - `todo_list`: listens on `todos` and reloads `GET /todos` fragment into `<ul id="todos">`.

## Build & Run

In-memory store (`MemBackend`):

```bash
OUT=$CASCABEL_SCRATCH/todo-example/out ./examples/todo/build.sh
$CASCABEL_SCRATCH/todo-example/out/todo --self-check
$CASCABEL_SCRATCH/todo-example/out/todo --page
HOST=127.0.0.1 PORT=4732 $CASCABEL_SCRATCH/todo-example/out/todo
```

SQLite store (`SqliteBackend`, links system `libsqlite3`):

```bash
OUT=$CASCABEL_SCRATCH/todo-example/out-sqlite ./examples/todo/build-sqlite.sh
TODO_DB=$CASCABEL_SCRATCH/todo-example/out-sqlite/todo.sqlite3 \
HOST=127.0.0.1 PORT=4732 $CASCABEL_SCRATCH/todo-example/out-sqlite/todo_sqlite
```

Full smoke test (HTTP/CSP/SRI checks, two-tab headless Chromium live WebSocket test, and SQLite persistence across restart):

```bash
CHROME_LIBS=$CASCABEL_SCRATCH/features/final/chrome-libs/root/usr/lib/x86_64-linux-gnu \
OUT=$CASCABEL_SCRATCH/todo-example/out PORT=4791 PORT_SQLITE=4792 \
./examples/todo/smoke-with-rattle.sh
```

## Root `build.sh` Integration (for merge)

Add the following case to `binary_line()` in root `build.sh` and append `todo` to `ALL_BINARIES`:

```bash
    todo)            echo "$here/examples/todo/src/main.rs core std cascabel_core client_expr cascabel client_wasm client_shim db_schema db_query db_sqlite db_runtime cascabel_forms" ;;
```

## Guarantees (Honesty)

| Area | Guarantee | Basis |
|---|---|---|
| Schema validation & parameterised SQL | Proved (except `selfcheck`/Rust-dialect files) | `db_schema`, `db_query` in `./verify.sh` |
| Wasm client compilation & SRI/CSP | Enforced by types (`Wasm`, `WasmIslands`); tested | `client_wasm`, `client_shim`, `--self-check`, `smoke-with-rattle.sh` |
| Form derivation & checks | Drafted (contracts not checked); tested | `cascabel_forms`, `--self-check`, `tabs.js` |
| `examples/todo` binary | Tested only (`proved = False` in `BUILD.bazel`, both scripts skip proofs) | By default both scripts check bounds and integer overflow at run time outside the standard library. `build-sqlite.sh` links the system `libsqlite3`. |
