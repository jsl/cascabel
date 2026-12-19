# cascabel_scope_rule

The pure tenant rule behind `cascabel_scope`'s scoped transaction. Apps do not call it: they
declare `owned_by` marks with `cascabel_scope::Tenancy` and use `scoped_transaction`
(scope/USAGE.md). What it proves is in PROOF-STATUS.md.
