# db_sqlite: proof status

2026-12-19, Rattle `3237c1496`. See [docs/sqlite-verification.md](../../docs/sqlite-verification.md)
for the axioms and the trusted computing base.

| Check | Command | Result |
|---|---|---|
| Crate theorem | `bazel build //db/sqlite:db_sqlite` | passes. No `unproved`, no `proved = False`, no axiom, no hole. |
| Minimal app, conditional verdict | `bazel build //db/sqlite/verdict:sqlite_verdict` | passes; conditional on the 26 axioms of `axioms.bzl` (`verdict/sqlite_verdict.verdict.axioms`). The executable prints `sqlite_verdict: SQLite 3.55.0, tag 1 = "verdict-1"`. |
| Self-check, conditional verdict | `bazel build //db/sqlite/check:check`, `bazel run //db/sqlite/check:check` | passes; same 26 axioms; `self-check: all passed (7540 checks)`. |
| Unproved, system SQLite 3.53.4 | `SQLITE=system scripts/build-ffi.sh` | 7540 checks pass |
| Unproved, amalgamation 3.55.0 | `scripts/build-ffi.sh` | 7540 checks pass |
| Unproved, MemBackend only | `scripts/build-unproved.sh` | 6811 checks pass |
| rustc proxy | `scripts/rustc-check.sh` | 7540 checks pass |
| C side, adversarial | `scripts/shim-test.sh` | 2004 checks pass under ASan + UBSan and under TSan |

The self-check rows were rerun on 2026-12-29, after the lost-transaction checks added 265 (7275
before). They are tests: the theorem says nothing about when a transaction ends.

All Bazel targets need `vendor/sqlite3.c` (`scripts/fetch-sqlite.sh`).

## What the theorem covers

Everything but `src/ffi.rt` is in Rattle's Rust dialect, so the theorem says those functions are
**memory safe**: they may still panic (overflow, a bad index, `unwrap`) or not terminate. It also
says that every call of a foreign function meets that function's `requires`. Those goals come from
`src/ffi.rt` and are met as follows:

- `0 < db` / `0 < stmt` (a non-zero handle id): `conn.rs` checks each id before the call (a `.rs`
  function carries no fact across its boundary, so the check is at the top of each function that
  takes one). The checks never fire.
- `pos 0 ≤ℤ column` in `read_row`: a loop invariant, `proofs/Invariants.antt`. In `column_copy`, a
  check.
- The open-flag clause: the constants `OPEN_READ_WRITE` and `OPEN_READ_ONLY` are passed directly.

The default tactic (`proofs/Lib.antt`) proves all of them. Removing a check or the invariant makes
the build fail on the matching goal (checked after the change to handle ids: without the zero check
in `last_error`, goal `cascabel_sqlite_extended_errcode-code-requires : ⟦0 < db⟧`). Removing a
`requires` from an `unsafe` import makes the build fail ("a proved function uses
`db_sqlite::ffi::…`, which is foreign and unsafe"); removing an import from `axioms.bzl` makes the
verdict refuse ("no `--axiom` allows that").

These `requires` record `conn.rs`'s discipline; no axiom depends on them. `c/cascabel_sqlite.c`
validates every id against a registry of live handles, serializes each connection under its own
mutex and checks every column read, so each axiom holds at every argument and on any threads at
once (docs/sqlite-verification.md, "How the foreign interface is shaped"). The C side is trusted,
and tested adversarially by `scripts/shim-test.sh` (ASan + UBSan, and TSan: 2004 checks pass).

Not proved, and not claimed: that the backend is functionally correct, matches MemBackend, or
recovers from a crash. Those are tested by the self-check (conformance, differential, stress,
migration and recovery), which now runs as a conditionally verified executable.
