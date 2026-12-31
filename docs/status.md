# Project status

Cascabel is experimental. This snapshot includes a typed server and client,
database adapters, optional libraries and a supervised listener. Start with
[Building](building.md) to reproduce the results.

## Verification snapshot

For Cascabel v0.2.2 (December 2026), `./verify.sh` with Rattle `3237c1496`
reported **109 of 121 targets proved**. The table below describes the other
twelve in that run. The count includes conditional binary verdicts. A proof
may cover memory safety alone.

To check this revision with Rattle Foundation `9e5782279`, follow the
[build instructions](building.md) and run `VERIFY_STRICT=1 ./verify.sh`.
The command prints a table and exits with status 1 if any target remains
unproved. The repository does not store a current run.

The `Unproved modules` column in `verify.sh` covers the target
and its tests. Across Rattle's `core`, `alloc` and `std`, upstream exclusions
rose from 12 to 17 modules, counting each module once per library.

| Remaining targets | Count | Meaning |
| --- | ---: | --- |
| JavaScript compiler, Fernet, schema check and two contract-tool fixtures | 5 | A contract, theorem or binary verdict failed. The fixtures exercise the tooling. |
| JavaScript trace generator, client runtime and stopwatch example | 3 | Blocked by the JavaScript compiler target. |
| Notes, board, todo and the testkit shell | 4 | Built with default proofs disabled. |

The [SQLite report](sqlite-verification.md) describes two conditional binaries
with 26 named foreign assumptions. The separate SQLite helper used by the
[production scenarios](production-evidence.md) is tested against the system
library and has no binary verdict.

## What to run

- `./check-with-rattle.sh` exercises script builds and self-checks.
- `VERIFY_STRICT=1 ./verify.sh //db/query:db_query` requires a specific proof.
  The full report without strict mode can exit successfully with open targets.
- `bash tools/evidence/check-release.sh` checks reviewed inventories and runs
  the small example. The [production harness](production-evidence.md) separately
  exercises ten lifecycle scenarios using disposable local state.

See [Guarantees](guarantees.md) for individual claims and the
[roadmap](architecture-roadmap.md) for unfinished work.
