# One command from declaration to commit

**Proposal for the next vertical slice.** Keep the existing secure builder, typed
pages, SQLite and Wasm defaults. Give a reviewer one place to see what an
operation reads, what it can change and what happens after commit. The names
below describe a design. They are not APIs available today.

## The public example

Extend Board with “move card and append history”. The same declaration should
drive a form POST and a typed procedure. Declare input, result, action, account
scope, refusal cases and the change event. A reviewer should be able to answer
who can move a card, which rows change together and how a stale tab recovers.

Today [card creation](../examples/board/src/main.rs) calls
`TenantTable::insert` before `publish_to`. [The table](../scope/src/lib.rs)
commits the insert inside its own transaction. [The router](../server/src/secure.rs)
flushes queued events on handler success. A later refusal can therefore leave
the row committed without a notification. A shared borrow of application state
also allows calls to [Db::transaction](../db/runtime/src/pool.rs) through
`&self`. Limit the current read guarantee to shared access through that argument.

## Proposed execution rules

1. Link destinations, methods, policy names, wire shapes and audiences before
   serving. Derive navigation from registered read destinations and form actions
   from registered commands. A typed path alone establishes encoding.
2. Resolve the principal once. Supply a scoped read view to queries and a scoped
   write transaction to commands. Keep the raw pool in the composition layer.
   Apply scope to lookups, references, counts, changes and deletes. Explicitly
   declare global tables. This constrains framework operations only.
3. Check mutable facts such as ownership inside the transaction on each attempt.
   Share that transaction across both tables. A domain refusal after the first
   update must abort the attempt. Check that the result and event can be encoded
   before returning success from the transaction.
4. The database can replay work on Busy. Each attempt accumulates its own effect
   data. Persist durable work with the rows, using the jobs adapter when enabled.
   Keep external calls outside the retry loop. Notify the local hub after commit.
5. Treat live events as hints. Refetch a scoped snapshot on reconnect or cursor
   loss. For retryable commands store the operation key, principal, scope, input
   identity and outcome together. Check authorization before returning a previous
   outcome. Reject reuse with different input. Make durable consumers idempotent.

A linear reply token accounts for a local obligation. It cannot establish remote
delivery. A disconnect after commit is an uncertain result for the caller.

## Dependency direction

- Pure route, policy, wire and value libraries sit below both client and server.
  Extract shared names, bounds and values from `client/expr` with golden wire tests.
- Put the location record beside policy so persistence can use it without the
  HTTP server. Keep form planning separate from server glue and island rendering.
- The web kernel owns dispatch, required policy phases and typed outcomes.
  A default application composes pages, forms, scoped storage and sessions.
  Keep administration, accounts, jobs, mail and outbound HTTP optional.
- Transport adapters share admission, timeouts and completion accounting. Keep
  sockets on the reactor and blocking work on bounded workers. Open pools after
  worker creation. Test TLS and plain TCP with the same lifecycle cases.

## Acceptance sequence

First pin build evidence for the libraries under the command. Then implement
the transaction view, wire both adapters and exercise the following cases on
the memory and SQLite backends. Keep each claim at its actual evidence level.

| Case | Required evidence |
|---|---|
| Read attempts a framework write | Negative type-check with the expected diagnostic |
| Similar cards in two accounts | Scoped reads, counts, references, changes and events agree on the account |
| Refusal after the move | Card unchanged, no history, job or notification |
| One Busy retry | One move, one history row and one durable intent |
| Worker exits after commit | Same scoped retry returns the outcome, reconnect sees the move |
| Removed destination or mismatched signature | Startup rejects both form and procedure inconsistencies |
| Occupied writer | Independent reads and heartbeats meet a declared latency budget |

A passing library build covers none of these application scenarios on its own.

The [local library evidence check](../tools/evidence/README.md) implements
the first step for the database runtime and its dependencies.
