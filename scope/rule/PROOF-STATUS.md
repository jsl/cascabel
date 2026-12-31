# cascabel_scope_rule: proof status

`bazel build //scope/rule:cascabel_scope_rule` passes (verified build, no axioms, nothing left
out). `tools/agent/check scope/rule --planted` also refuses 13 of 13 planted bugs (planted.json), each by
the function whose contract it breaks, and the must-not-compile demo (broken/forge_account.rs). This is a library build, not a verdict on a program:
[what that leaves open](../USAGE.md#where-the-proof-stops).

"Exact" below means that the clauses say what is returned in every case.

| Claim | Function | Status |
|---|---|---|
| An `Account` holds exactly the id it was made from; it can only be made by `Account::new` (private field) | `Account::new`, `Account::id` | proved; the literal is refused (broken/). That `new` refuses 0 and negative ids is **tested** (0 and -3, tests/) |
| The mark of an entity is the declaration's, `None` past its end | `mark_at` | proved (`found`, `missing`; proofs/Lib.antt) |
| The tenant predicate is `Cmp(Field account, Eq, Int tenant)`: the account is a `Value`, not text | `predicate` | proved |
| A guarded filter is `And[predicate, caller's filter]` | `guard` | proved |
| Owned entity ⇒ `Ok(And[account = tenant, filter])`; global ⇒ refused `Global`; unknown ⇒ refused `OutOfRange` | `scope_filter` | proved, exact. That a refusal hands the caller's filter back unchanged is in the code, not in the contract |
| A scoped select keeps entity, order, limit and offset and has the guarded filter; global/unknown refused | `scope_select` | proved, exact, but for the select that a refusal hands back |
| `Ok row` exactly when the entity is owned and `row`'s account column is `Int tenant`; the row returned is the row given (definition, id, values); every other row is refused: another value ⇒ `OtherTenant`, no such column ⇒ `OutOfRange`, a global entity ⇒ `Global`, an unknown one ⇒ `OutOfRange` | `tenant_row` | proved, exact (clauses `accepted`, `accepts`, `other`, `short`, `global`, `missing`). That `entity` is the row's own table is the caller's part |
| The same decision on a list of values, without the row | `in_tenant` | proved, exact. `tenant_row` rests on it and on `ValidRow::values` (db/schema), which is proved to return the row's values |
| A non-Null `Ref` to an owned entity gives the by-id select `And[account = tenant, id = ref]` on that entity; an unknown target is refused | `ref_probe` | proved. Null, a global target, another kind of value and the select's `limit 1` are **tested** (tests/) |
| Two classifications are the same; a second one for an entity is kept if it is the same and a conflict if not | `same_class`, `assign_class` | proved, exact |
| The mark of a class: owned keeps its column, global and system give `Global` | `class_mark` | proved |
| A list of slots is accepted exactly when each is classified without conflict, and gives the mark of each | `verify_classifications` | proved. Which slot a refusal names is **tested** (tests/) |
| The class of an entity is the declaration's, `None` past its end | `class_at` | proved |
| `global_*` reads: global allowed; owned, system and unknown refused, each with its reason | `global_read_allowed` | proved, exact |
| `global_*` writes: a strict tenancy refuses all; otherwise global allowed, system and unknown refused; **an owned entity is refused with `OtherTenant` in both** | `global_write_allowed` | proved |
| The names of the refusals (`code`), and the entity a `StrictRefusal` names | `Refusal::code`, `StrictRefusal::code`, `StrictRefusal::entity` | no contract: they end and do not panic |
| Every Ref field of a written row is probed; every statement of a scoped transaction goes through these functions | the shell (`cascabel_scope`, Rust dialect) | **tested**, not proved (scope/tests) |
| Rendering of the guarded statements: the account goes to the database as a bound parameter | the drivers | not part of this crate. db_query's `render`, whose text the SQLite driver sends, is proved to put it in the list of parameters and never in the text (its Q2/Q3). The PostgreSQL driver makes the text of a select itself (`select_text`); there it is **tested** |
