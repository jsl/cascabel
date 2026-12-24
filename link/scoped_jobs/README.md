# Scoped deliveries

Declare one OutboxDecl<Envelope> per operation and register
Registry::deliver with deliver::<YourWorker>. In multi-tenant databases,
prefer `cascabel_scoped_jobs::post(tx, &jobs, &kind, &grant, local_key, &envelope)`
(or `scoped_key(&grant, local_key)`) instead of raw `Jobs::post` with an
unprefixed key. `post` checks that `envelope.account()` matches
`grant.target().account` and `envelope.principal()` matches
`grant.subject().principal()` before writing anything (failing closed with
`AccountMismatch` / `PrincipalMismatch` and zero DB writes), and encodes the
outbox key using the proved plain-Rattle helper `cascabel_jobs::scoped_key_bytes`
as `t<decimal(account)>_<local_key>` (8 to 64 ASCII bytes of `A-Z a-z 0-9 - _`;
never truncated — rejects `account == 0`, empty/invalid `local_key`, `< 8`
bytes, and `> 64` bytes including `u64::MAX` boundaries).

Among scoped callers on the same `OutboxDecl`, injectivity is proved in AnTT
(`jobs/proofs/Answers.antt`: `scoped_key_injective`, `scoped_key_valid`, plus
non-vacuous witnesses): distinct `(account, local_key)` pairs cannot alias
(for example, `t1_0_order42` and `t10_order42` are distinct because `'_'`
terminates the decimal prefix). **Important caveats:**
- **Raw-key coexistence:** `cascabel_outbox` still uses `UNIQUE(kind, key)`
  with no `account` column and raw `Jobs::post` is unchanged. A raw caller
  sharing the same `OutboxDecl` kind that manually posts `t101_order-000042`
  will collide with `scoped_jobs::post` for `(101, b"order-000042")`. Use
  disjoint `OutboxDecl` kinds (or a separate table/namespace) whenever raw and
  scoped callers coexist.
- **Same-key, different-body dedupe:** `cascabel_outbox` does not compare
  parcel bodies on dedupe; posting the same `(account, local_key)` twice for
  the same tenant returns `Posted { deduped: true }` with the first parcel's
  id and job id even if the body differs.

Version 1 stores kind, resource, action, account, principal, object and
opaque bytes. The header consumes 28 bytes of the existing parcel limit.
Only include identifiers safe for durable storage. The envelope conveys
a request, never a serialized grant.

A trusted worker fixes the kind. For delegated work resolve must reload
the current subject, object, membership and policy for the intended
operation. Only matching fresh Allowed evidence reaches apply. Recheck
inside a write transaction if policy can change before commit. Scheduled
work additionally requires the configured service principal for the account.
A transient lookup error can request retry. All other denials fail the claim.

Notifications cannot call apply. Implement notify to validate the key,
account and payload against the committed receipt before performing
the external effect. The default refuses. This hook permits a notification
of a committed event even after the actor has left. The receiver owns
deduplication across delivery attempts. A successful enqueue alone never
establishes authority for a second write.

Run `link/scoped_jobs/check.sh` for the SQLite restart, duplicate delivery,
changed membership, two-account, service identity, codec, and scoped-outbox
regression cases, and `link/scoped_jobs/check-pg16.sh` to run the same
scoped-outbox regressions against a disposable PostgreSQL 16 container.
Tests use a fixture resolver. No live identity provider is required.
