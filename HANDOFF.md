# Cascabel maintainer guide

See [Contributing](CONTRIBUTING.md) for submission guidelines and AI attribution.
Start with [the design principles](docs/philosophy.md), [building](docs/building.md)
and [the roadmap](docs/architecture-roadmap.md). For application development,
use the [application guide](AGENTS-APP.md).

## Working on a package

1. Read the package's usage guide, contracts, tests and proof status. Check the
   dependency direction against the [architecture roadmap](docs/architecture-roadmap.md).
2. Use an isolated checkout and a writable, disk-backed scratch directory. Keep
   the compiler checkout clean. Give concurrent tests separate databases and ports.
3. Write a regression test for a fix. Use `tools/agent/check core --fast` as an
   example of the fast cycle. Run the full package check and proof targets before
   claiming a guarantee. See [contract tools](docs/contract-tools.md).
4. Review contract and trust changes separately. Preserve the reviewed lock
   until a person approves the change. Report assumptions, unchecked modules,
   disabled proofs and any test that was skipped.
5. Update usage examples and the relevant proof status. Run the
   [release checks](tools/evidence/README.md) for changes that affect shared
   builds or runtime evidence. Compare candidate evidence with the reviewed
   files before accepting it.

## Reading historical records

Package proof reports and compiler findings record experiments at particular
points in development. Short commit IDs and branch names there refer to the
development history. For current results, run the commands against this tree.
[Project status](docs/status.md) summarizes the initial snapshot and links to
the tests. [Models](MODELS.md) records the agents credited in development.
