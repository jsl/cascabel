# Architecture work in order

## Package distribution

Cascabel 0.1.0 builds from source. Shed is a separate experiment in package management for Rattle. The proposed pilot will check a small dependency graph using the existing Bazel proof targets. There is no Shed installation step for this release.

## Framework milestones

Start with the evidence a developer can trust. Keep changes independently
reviewable. Each row names a completion test; a row counts as complete only
after its test has run on the assembled implementation. The status column says
how far each step has been exercised, not that it is finished.

| Order | Priority | Work | Status | Completion test |
|---|---|---|---|---|
| 1 | P0 | [Verification integrity](../tools/evidence/README.md#local-release-check) | Complete | A failed or partial metadata query cannot yield a proof verdict. Check discovery, opt-outs, missing actions, binary verdicts and genuine empty exception sets. Compare JSON dependency inventories, foreign assumptions and contract locks against reviewed local baselines. |
| 2 | P1 | Runtime integration | Opt-in listener tested | Drive real plaintext and TLS listeners with blocked work, saturated capacity, queued disconnect, running timeout, same-key retry, connection reuse and drain. Bound handshakes, connections, outstanding requests, streams and output bytes separately. Check independent liveness and one durable commit. |
| 3 | P1 | Supervision | Worker and launcher tested | Construct application resources inside each worker, mark readiness, enforce a restart window, escalate repeated failures and drain to a deadline. Test repeated process exits and reopening durable state. Document which connections and volatile state are lost. |
| 4 | P1 | Endpoint declarations | Typed API and strict admin forms tested | One declaration supplies registration, parameter codecs, policy, effect, reverse URL, form action and link evidence. Move a route, round-trip real parameters, reject read/write substitutions, account for external URLs and submit strict admin forms in a browser. |
| 5 | P1 | Scoped jobs | SQLite restart and scope tested | Keep an optional adapter over the generic queue. Resolve trusted scope for versioned intents, distinguish committed notifications from delegated commands and name scheduled service identities. Exercise two accounts, changed authorization, restart and duplicate delivery. |
| 6 | P2 | Browser identity | Wasm reset and Chromium trace tested | Require stable keys for retained row state or explicitly reset it. In Chromium edit, reorder, remove, apply a late response and click. Compare record IDs, focus, values, handlers and effects across the evaluator, Wasm and browser. |
| 7 | P2 | End-to-end evidence | [Reference application tested](../tools/evidence/README.md#application-evidence) | Bind the build inventory to the actual application manifest, listener mode and behavioural test results for one revision. Demonstrate that a removed route, changed policy, missing runtime check or unreviewed assumption prevents release. |

Keep the pure core independent of deployment, storage and provider choices.
The build inventory in step 1 supplies one input to step 7. Passing a library
build cannot certify the listener or establish durable delivery.

All seven steps have been exercised together. The listeners stay opt-in until
an application selects its limits. The live counter demonstrates volatile
reset; the durable command and scoped outbox suites exercise persistence
separately; Wasm identity is tested by the three-way trace and Chromium. None
of these behavioural checks turns an unproved component into a proved one.

SQLite has its own evidence: two executables carry conditional verdicts on 26
reviewed foreign assumptions, while the helper the production evidence runs is
tested only ([sqlite-verification.md](sqlite-verification.md)).

## Application compatibility checks

Before adopting a new schema type, migrate existing rows on both SQLite and
PostgreSQL and compare exact wire values. Exercise account switching alongside
membership revocation and object guards. For an API migration, select a single
operation and replay public contract fixtures through a generated client.
Compare status codes, authorization, pagination and decimal representations.
Keep application-specific conventions outside the framework.

See the [integration checklist](self-test-gaps.md) for regression coverage.
