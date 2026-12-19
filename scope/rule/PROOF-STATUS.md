# cascabel_scope_rule: proof status

`bazel build //scope/rule:cascabel_scope_rule` passes (verified build, no axioms, nothing left
out). `tools/agent/check scope/rule --planted` also refuses 8 of 8 planted bugs (planted.json)
and the must-not-compile demo (broken/forge_account.rs).

| Claim | Function | Status |
|---|---|---|
| An `Account` holds exactly the id it was made from; it can only be made by `Account::new` (private field) | `Account::new` | proved; the literal is refused (broken/) |
| The mark of an entity is the declaration's, `None` past its end | `mark_at` | proved (`found`, `missing`; proofs/Lib.antt) |
| The tenant predicate is `Cmp(Field account, Eq, Int tenant)`: the account is a `Value`, so db_query's `render` binds it as a parameter (db_query Q2/Q3) | `predicate` | proved |
| A guarded filter is `And[predicate, caller's filter]` | `guard` | proved |
| Owned entity ⇒ `Ok(And[account = tenant, filter])`; global ⇒ refused `Global`; unknown ⇒ refused `OutOfRange` (the filter handed back) | `scope_filter` | proved |
| A scoped select keeps entity, order, limit and offset and has the guarded filter; global/unknown refused | `scope_select` | proved |
| `in_tenant` Ok ⇒ the entity is owned and the row's account column is `Int tenant`; global refused | `in_tenant` | proved |
| A non-Null `Ref` to an owned entity gives the by-id select `And[account = tenant, id = ref]` on that entity | `ref_probe` | proved |
| Every Ref field of a written row is probed; every statement of a scoped transaction goes through these functions | the shell (`cascabel_scope`, Rust dialect) | **tested**, not proved (scope/tests) |
| Rendering of the guarded statements | db_query `render` | proved there (Q2/Q3), not restated here |
