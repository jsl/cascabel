# Cascabel 0.2.0 and Shed CLI 0.2.0

Cascabel is an experimental web server and framework for [Rattle](https://github.com/anthropics/rattle), an experimental language. [Run the notes example](quickstart.md) on x86-64 Linux.

## What changed in 0.2.0

- Choose how a busy WebSocket server handles messages before admission. The overload hook and bounded first-frame deferral are opt-in. Existing applications keep their default close behavior.
- Reuse PostgreSQL sessions through a bounded pool. Checkout can validate idle sessions within the acquisition deadline. The experimental commit evidence API distinguishes an unknown outcome from a definite refusal. An unknown commit must be reconciled before retrying.
- Build packages with multiple crates using [Shed CLI](https://github.com/jsl/cascabel/tree/v0.2.0/tools/shed). Inspect public functions and contract gaps. Existing v1 manifests still work.
- If you maintain your own direct compiler scripts, include `shed_media_type` from `media_type/src/lib.rt` as in the repository build scripts. Allow for `Vary: Accept` on negotiated error responses.

The release verification run proved 108 of 120 Bazel targets. Proof scope varies by target. See [project status](status.md) for exceptions and [guarantees](guarantees.md) for assumptions.

# Cascabel 0.1.0

This experimental release targets x86-64 Linux. [Start with a notes app](quickstart.md)
or [build the full framework](building.md). Cascabel builds from source against
a pinned Rattle checkout. Shed is a separate package-management experiment.

## What you can try

- Render HTML from typed values, register typed routes and validate form
  submissions. The optional [CSS linker](css.md) checks class declarations
  against an ordinary stylesheet.
- Compile client islands to WebAssembly and send updates over WebSockets.
  The [client guide](wasm.md) describes the remaining proof obligations.
- Connect a secure router to sessions, object guards and an optional
  [second-factor gate](mfa.md). The gate requires explicit installation.
- Run the [production example](production-evidence.md) through two tenants,
  durable writes, job delivery, worker replacement, drain, migration and
  backup restoration.

## What was checked

The release tree passed the root Rattle self-check, the release evidence
gate and ten production scenarios. The full Bazel report recorded 102 of
114 targets proved. [Project status](status.md) lists the remaining twelve.
Read [Guarantees](guarantees.md) for the scope of the proofs.

Two SQLite binaries have conditional verdicts with 26 named foreign
assumptions. The production example's system SQLite helper is tested only.
The JavaScript compiler and Fernet implementation still have open proofs.
Evaluate the relevant trust boundaries before using the framework with real data.

## Reproduce the checks

From a clean checkout with the [build prerequisites](building.md) installed
and the scratch environment set up, run the following commands.

```sh
db/sqlite/scripts/fetch-sqlite.sh
./check-with-rattle.sh
./verify.sh
bash tools/evidence/check-release.sh
python3 -B tools/evidence/production.py --port 39264
```

The full verification report includes unresolved targets. For an individual
proof gate, use `VERIFY_STRICT=1` with the specific target. Keep reports and
generated apps outside the checkout used for release evidence.

[Contributions](../CONTRIBUTING.md) from people working with AI agents are welcome.
The [model credits](../MODELS.md) describe how the project was built.
