# ZIP32 for Rattle

Write reproducible ZIP archives with uncompressed entries, or read them in
memory and check their CRCs. The library depends only on Rattle's standard
library. It does no filesystem I/O.

See the [usage guide](USAGE.md), [archive example](examples/archive_demo.rs)
and [proof scope](PROOF-STATUS.md). Names must be unique relative ASCII
paths. The reader rejects DEFLATE, ZIP64, extra fields and comments.
Bound input sizes and entry counts before parsing. Duplicate checks can take
quadratic time.

This is a community source listing. The Shed contract snapshot awaits review.
For the [pinned toolchain](../docs/building.md), run these commands from the
Cascabel repository root on x86-64 Linux.

```sh
tools/agent/check zip32 --fast --md
VERIFY_STRICT=1 ./verify.sh //zip32:shed_zip32
```

The first command runs executable checks. The second checks contracts and
proofs. The project is dual licensed under [MIT](../LICENSE-MIT) or
[Apache 2.0](../LICENSE-APACHE).
