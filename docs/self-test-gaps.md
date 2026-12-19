# Framework integration checklist

These identifiers connect design notes and regression tests across packages.
They describe framework behaviour without requiring a separate application.
Use the [roadmap](architecture-roadmap.md) for sequencing.

## Work still to validate

| IDs | Integration requirement |
| --- | --- |
| GAP-1, GAP-23 | Unify calendar epochs and support date, instant and exact-decimal fields across schema validation, storage, migrations and JSON. See [database design §11](../db/DESIGN.md). |
| GAP-2, GAP-4 | Make byte limits explicit and distinguish application refusals from storage errors at transaction boundaries. |
| GAP-8, GAP-9 | Cover computed form inputs and typed refusal messages with matching server and client examples. |
| GAP-13 | Recheck membership and authorization when changing the active account. Test removal between lookup and commit. |
| GAP-15, GAP-16 | Check deployment-specific host policy and shared database ownership when mounting administration routes. |

## Regression coverage to retain

| IDs | Behaviour to exercise |
| --- | --- |
| GAP-3, GAP-6, GAP-17 | Use read-only database access for reads and strict tenant rules for references and multi-entity writes. Test rollback and cross-tenant refusal. |
| GAP-5, GAP-18 | Preserve [exact JSON numbers](json-numbers.md) and validate runtime currencies at conversion boundaries. |
| GAP-7, GAP-10 | Check [island form controls and model-dependent reloads](../client/expr/USAGE.md) on both renderers. |
| GAP-11, GAP-12, GAP-14 | Test object guards, secondary permission checks and CSRF handling together on secure forms. See [access control](access-control.md). |
| GAP-19, GAP-21, GAP-22 | Exercise typed administration links, checked boxes and browser form submissions under CSRF protection. |
| GAP-20, GAP-24 | Check joined columns, formatting and aggregate results against CSV output. |
| GAP-25, GAP-26 | Test mail delivery with a memory transport and the durable queue. |
| GAP-27, GAP-28, GAP-29 | Carry tenant authority into jobs, share read state and commit job writes atomically. See [worker checks](../jobs/PROOF-STATUS.md). |
