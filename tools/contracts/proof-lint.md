# Reviewing public contracts

Run on a staged, read-only crate with its src directory and exact revision.

    python3 -B tools/contracts/proof_lint.py path/to/crate --package owner/name --revision COMMIT

This source scan never builds the input. Feed untrusted inputs through isolated,
resource-limited intake. Keep the source mapping and omitted file list. A missing
BUILD file leaves build settings unknown. A null proof verdict needs a separate
verified build. Treat Rust dialect and unresolved items as unknown. Only calculate
coverage when the denominator is known, and say whether exports were reconciled
with the compiler.

Use coverage.py scan and diff for the underlying function inventories. Compare
like targets and scanner versions. Report newly covered functions separately
from additions, removals, signature changes and lost clauses. A changed clause
requires review for meaning. A finding fingerprint groups recurring messages
for one symbol and rule across line shifts. The revision and source digest
identify the observed payload separately.
