# A reference application: RealWorld (Conduit) on Cascabel

[jsl/cascabel-realworld](https://github.com/jsl/cascabel-realworld) is a standalone
repository with a [RealWorld](https://github.com/realworld-apps/realworld) JSON API backend
written on Cascabel 0.1.0 and PostgreSQL, compared with an Elixir/Phoenix implementation of
the same API. It was built against the `v0.1.0` tag from outside this repository, as an
application author would.

What it contains:

- the server, on `cascabel_dispatch::listener::serve` and `db_postgres`;
- a black-box behaviour contract run against both servers
  ([contract](https://github.com/jsl/cascabel-realworld/blob/main/docs/contract.md));
- a small domain crate with checked contracts, and a negative example the checker refuses
  ([guarantees](https://github.com/jsl/cascabel-realworld/blob/main/docs/guarantees.md));
- a benchmark with its method, raw data and limitations
  ([method](https://github.com/jsl/cascabel-realworld/blob/main/docs/benchmark.md),
  [results](https://github.com/jsl/cascabel-realworld/blob/main/docs/results.md),
  [raw data](https://github.com/jsl/cascabel-realworld/tree/main/results)).

## What was measured

On an AMD Ryzen 7 3700X (server on 4 cores, PostgreSQL 16 on 2 cores, loopback, one
connection per request), the Cascabel server served 10,579 successful article-read
requests/s at 64 clients with 7.1 ms p99 and 0 errors; the Phoenix 1.5 reference served
8,665 with 9.4 ms p99. On the other workloads the reference was faster: a 20-article list
page (1,616 against 4,286 requests/s), a durable comment write (1,040 against 6,420) and a
read-mostly mix (2,882 against 6,858), all at 64 clients with 0 errors. The Cascabel server
used 0.7 to 3.7 CPU cores and about 10 MiB of memory where the reference used about 7.8
cores and 210 MiB. One machine, one run; the results page lists the limitations.

Rattle checked that every byte of an article slug is a digit, a lower-case ASCII letter,
`_`, `-` or a non-ASCII byte, that the evidence value required to change or delete an
article or comment exists only when the acting user is its author, and that a list's row
limit never exceeds 100 — as properties of the library crate `//domain:conduit_domain`,
assuming the Rattle toolchain and standard library. **The benchmarked binary is an unproved
build with no verdict**, and no endpoint is proved: Cascabel 0.1.0 has no Bazel target for
the PostgreSQL connection shell, so a PostgreSQL-backed server cannot get a verdict.

## What it found in Cascabel 0.1.0

These explain most of the gap, and are properties of the framework rather than of the
application (evidence in the results page):

- **The worker-pool listener polls.** The accept loop and the thread waiting for a handler's
  reply each sleep 1 ms when idle (`runtime/dispatch/src/listener.rs`), which puts a floor of
  about 2 ms under every request: one client gets 462 requests/s. The reactor behind
  `cascabel::start` answers the same request in 0.09 ms.
- **Ordered selects cannot use the primary-key index.** The query layer emits
  `ORDER BY "id" DESC NULLS LAST, "id" ASC NULLS FIRST`, which does not match the index
  order in PostgreSQL, so each page of a list sorts the whole table.
- **One writer at a time.** One writer connection, an advisory lock per write transaction
  and exclusive state for write handlers give about 1,000 durable writes/s whatever the
  client count; reads wait behind writes.
- **No keep-alive**: every reply closes its connection.
