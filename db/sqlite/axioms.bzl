"""The foreign assumptions of a program that links db_sqlite with a verdict.

One entry per import of src/ffi.rt, by its full path, never `db_sqlite::ffi::*`: a new import
that a program reaches then fails its verdict build until it is added here, which is the point at
which someone has to review it (docs/sqlite-verification.md, "The axioms"). No entry has a ".",
so none is a logical axiom (rattle/bazel/rules.bzl splits `axioms` on that).

    load("//db/sqlite:axioms.bzl", "SQLITE_AXIOMS")
    rattle_binary(..., axioms = SQLITE_AXIOMS, cc_deps = ["//db/sqlite:sqlite3_c"])
"""

SQLITE_AXIOMS = [
    # SQLite's own function (1).
    "db_sqlite::ffi::sqlite3_libversion_number",
    # db_sqlite's own C functions, c/cascabel_sqlite.c, over handle ids that it checks (25).
    "db_sqlite::ffi::cascabel_sqlite_open",
    "db_sqlite::ffi::cascabel_sqlite_close",
    "db_sqlite::ffi::cascabel_sqlite_busy_timeout",
    "db_sqlite::ffi::cascabel_sqlite_extended_result_codes",
    "db_sqlite::ffi::cascabel_sqlite_extended_errcode",
    "db_sqlite::ffi::cascabel_sqlite_changes",
    "db_sqlite::ffi::cascabel_sqlite_last_insert_rowid",
    "db_sqlite::ffi::cascabel_sqlite_errmsg",
    "db_sqlite::ffi::cascabel_sqlite_prepare",
    "db_sqlite::ffi::cascabel_sqlite_finalize",
    "db_sqlite::ffi::cascabel_sqlite_step",
    "db_sqlite::ffi::cascabel_sqlite_reset",
    "db_sqlite::ffi::cascabel_sqlite_clear_bindings",
    "db_sqlite::ffi::cascabel_sqlite_bind_null",
    "db_sqlite::ffi::cascabel_sqlite_bind_int64",
    "db_sqlite::ffi::cascabel_sqlite_bind_double",
    "db_sqlite::ffi::cascabel_sqlite_bind_text",
    "db_sqlite::ffi::cascabel_sqlite_bind_blob",
    "db_sqlite::ffi::cascabel_sqlite_column_count",
    "db_sqlite::ffi::cascabel_sqlite_column_type",
    "db_sqlite::ffi::cascabel_sqlite_column_int64",
    "db_sqlite::ffi::cascabel_sqlite_column_double",
    "db_sqlite::ffi::cascabel_sqlite_column_bytes",
    "db_sqlite::ffi::cascabel_sqlite_column_text",
    "db_sqlite::ffi::cascabel_sqlite_column_blob",
]
