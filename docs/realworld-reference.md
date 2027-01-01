# RealWorld on Cascabel

[jsl/cascabel-realworld](https://github.com/jsl/cascabel-realworld) implements the
[RealWorld](https://github.com/realworld-apps/realworld) JSON API with Cascabel 0.1.0
and PostgreSQL. It uses the experimental Rattle web server through
`cascabel_dispatch::listener::serve` and the `db_postgres` adapter.
The [Rattle revision pinned by Cascabel 0.1.0](https://github.com/jsl/cascabel/blob/v0.1.0/MODULE.bazel)
predates [Rattle Foundation v0.1.0-preview.4](https://github.com/rattle-foundation/rattle/tree/9e57822798fe1ee3dd8db771fc9cd88ac631c053).

The [same HTTP client](https://github.com/jsl/cascabel-realworld/blob/7221d14706cfd3f10fedc3ba83daaa1ae9fc6b7d/docs/contract.md)
ran against both Cascabel and an Elixir/Phoenix 1.5.10 reference. Both passed 56 shared
checks on an empty database and eight more after restarting. Cascabel passed 19 additional
specification checks and the reference passed five. The benchmarks cover shared behavior only.

## Results at 64 clients

Cascabel served more single-article reads per second. Phoenix served more list, write and
mixed requests. The table shows median successful requests per second and median p99 latency
across five closed-loop trials with one connection per request.

| Workload | Cascabel req/s | p99 (ms) | Phoenix req/s | p99 (ms) |
| --- | ---: | ---: | ---: | ---: |
| Article by slug | 10,579 | 7.09 | 8,665 | 9.37 |
| List of 20 articles | 1,616 | 44.52 | 4,286 | 17.84 |
| Durable comment write | 1,040 | 70.83 | 6,420 | 12.68 |
| Read-heavy mix | 2,882 | 45.02 | 6,858 | 12.39 |

With a fixed offered rate below saturation, **Phoenix had lower p99 on all four workloads**.
For example, at 2,000 article reads per second the p99s were 1.25 ms for Phoenix and
2.31 ms for Cascabel. None of the trials in the table reported errors. Across all 399
trials, eight requests failed in one 128-client Cascabel calibration trial.

Both servers had four physical cores with eight hardware threads. Across the four rows
above, median server CPU time per second was 0.69–3.74 seconds for Cascabel and
7.45–7.86 for Phoenix. Median peak resident memory was 9–11 MiB and 209–246 MiB,
respectively. These figures cover the server process. PostgreSQL ran on two other cores.

This was one run on a Ryzen 7 3700X using loopback, a small dataset and PostgreSQL 16.15.
The Phoenix version dates from 2021. The reference had added indexes, and the two
servers differed in transaction isolation and write concurrency. See the
[method](https://github.com/jsl/cascabel-realworld/blob/7221d14706cfd3f10fedc3ba83daaa1ae9fc6b7d/docs/benchmark.md),
[results and limitations](https://github.com/jsl/cascabel-realworld/blob/7221d14706cfd3f10fedc3ba83daaa1ae9fc6b7d/docs/results.md)
and [raw trials](https://github.com/jsl/cascabel-realworld/tree/7221d14706cfd3f10fedc3ba83daaa1ae9fc6b7d/results).

## What the proofs cover

Rattle checked three properties of [the domain library](https://github.com/jsl/cascabel-realworld/blob/7221d14706cfd3f10fedc3ba83daaa1ae9fc6b7d/docs/guarantees.md).
Every slug byte is an ASCII digit, lowercase letter, underscore, hyphen or non-ASCII byte.
Owner evidence requires matching actor and author IDs. List limits never exceed 100.
The proofs assume the Rattle toolchain and standard library. **The timed executable
was an unproved optimized build.** The endpoint handlers have no proof verdict, and
Cascabel 0.1.0 lacks a Bazel target for the PostgreSQL connection shell.

## Where to investigate next

- **Listener latency.** The worker pool sleeps for 1 ms on idle accept and reply polls.
  With one client, a database-free calibration request took about 2.17 ms versus
  0.09 ms on the single-threaded reactor. An article read on that reactor took
  0.47 ms. The reactor handled one request at a time.
- **List queries.** The benchmark query emitted
  `ORDER BY "id" DESC NULLS LAST, "id" ASC NULLS FIRST`. PostgreSQL sorted all
  5,000 rows for each page instead of serving this order from the primary-key index.
- **Write concurrency.** The tested configuration combined one writer connection,
  a schema-wide advisory lock and exclusive application state for write handlers.
  Comment throughput plateaued around 1,000 writes per second.
- **Connection reuse.** The listener closes each connection after one request.
  Both servers used fresh connections in this comparison.
