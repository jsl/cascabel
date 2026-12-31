---
name: cascabel-app
description: Build or change a web app on Cascabel (Rattle): declare schema, policy, config, routes, procedures and channels; run tools/agent/check and act on its JSON report; read proof failures. Use for app work in a Cascabel checkout, not for changing the framework's own crates.
license: MIT OR Apache-2.0
---

# Building a Cascabel app

Paths start at the root of a Cascabel checkout. Read `AGENTS-APP.md` there once (about
4,000 tokens); this page is the short form. For contracts, invariants and goals in Rattle
itself, use the `rattle` skill.

## The loop

1. `tools/agent/new app NAME` once. It writes `examples/NAME/` with its declarations at the
   top of `src/main.rs`, and it builds and passes its self-check as generated.
2. Change a declaration (section below), not plumbing.
3. `tools/agent/check examples/NAME --fast` while editing (about a second), and
   `tools/agent/check examples/NAME` before you stop. The exit status is the gate.
4. Read the JSON: `gate`, then `next_actions[]` (`action`, `text`, `file`, `line`), then
   `diagnostics[]` (`kind`, `message`, `hint`, `goals`). Fix the first action; run again.

`--fast` runs the unproved build, self-checks and demos that must fail to compile.
Never report it as proved.

## What to declare

| Declaration | Write | Reviewed as |
|---|---|---|
| Schema | `EntityDef { fields, uniques, checks }` | the table, forms and validation |
| Policy | `PolicyDecl::new().roles(..).resource(..).allow(..)` | `NAME --review` policy table |
| Configuration | `ConfigDecl` keys; secrets have no default | `NAME --review` configuration table |
| Routes and guards | `routes::x()`, `Router::secure(access).page_for(route, Guard::new(res, act), h)` | `NAME --review` registration table |
| Procedures | `Procedure::write(..)` or `glue::form_proc(plan, name)` | names, argument and result shapes |
| Channels | `Channel::new(name, codec)`, `channel_for(.., Audience::Tenant)` | who may listen |

Building blocks and their `USAGE.md` files are listed in `AGENTS-APP.md` section 4. If one
is missing, add it to the framework as a block (`tools/agent/new crate NAME`); do not work
around it in the app.

## Never

- Weaken a contract, add `requires`, drop `#[total]`, add an axiom, `proved = False` or an
  `unproved` module, or delete a failing test or `broken/` demo, to get a pass.
- Build HTML, SQL, headers or URLs from raw strings.
- Register a route without a rule or an explicit `public_*`.
- Claim more than the report shows: say proved (command), tested (check), or trusted.

## Proof failures in one line each

- `false-goal`: the checker found values that break the goal; fix the code or the contract.
- `returns...`: an `ensures` is not shown on that path; strengthen a callee or an invariant.
- `loop-X-preserved`: the loop invariant is too weak or wrong.
- `invariant_of-result`: a constructor builds a value that breaks its ghost invariant.
- `contract-name`: use `specs.NAME`, `types.MODULE-NAME`, `types.Enum.Variant`.

## Traps

By default the unproved app build panics on an out-of-bounds index or integer overflow.
A panic aborts the whole server. Return errors instead.
Use a disk-backed directory such as `$CASCABEL_SCRATCH` for scratch, never `/tmp`. Stop only your own processes.
