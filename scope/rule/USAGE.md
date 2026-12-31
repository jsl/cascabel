# cascabel_scope_rule

The pure tenant rule behind `cascabel_scope`'s scoped transaction. Apps do not call it: they
declare `owned_by` marks with `cascabel_scope::Tenancy` and use `scoped_transaction`
(scope/USAGE.md). What it proves is in PROOF-STATUS.md; what that gives an application, and where the
proof stops, is in [scope/USAGE.md](../USAGE.md#what-is-proved-what-is-tested).

Code that writes rows itself, like the two shells, sends the row that `tenant_row` returned, not the one it
had before.
