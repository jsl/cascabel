# Cascabel Unicode

An experimental text library for Rattle. Use it independently of the web
framework to normalize text, compare strings without regard to case, read
decimal digits or find grapheme and word boundaries as UTF-8 byte offsets.

Unicode 15.0.0 is the default. Unicode 18.0.0 requires an explicit build
from that version's data files. Keep the original text and compare stored
keys before changing versions. Segmentation follows the selected default
Unicode rules without locale tailoring.

## Try the standalone adapter

From the repository root, use the [pinned Rattle checkout](../docs/building.md)
and CPython 3.12 with Unicode 15.0.0. Set RATTLE_CHECKOUT to the directory
containing build/rattle and library, and CASCABEL_SCRATCH to a writable
disk-backed directory.

```sh
set -e
out=$(mktemp -d "$CASCABEL_SCRATCH/unicode.XXXXXXXX")
python3 -I unicode/generate.py "$out"
(cd "$out" && sha256sum -c "$OLDPWD/unicode/tests/data.sha256" &&
    sha256sum -c "$OLDPWD/unicode/tests/data-extra.sha256")
bash unicode/demo/build.sh "$out"
```

The demo compares nine sample lines with CPython. It runs an unproved build.
See [usage](USAGE.md) for bounded transforms, optional segmentation tables,
the Unicode 18 build and qualification commands.

## What the proof covers

The plain Rattle target `//unicode/proved:unicode_bounds` checks 62 functions,
including bounds, normalization steps and cursor transitions for grapheme
and word boundaries. The composed cursor proofs assume valid decoded inputs
and supplied character properties. Generated tables, decoding and the
Rust-dialect adapter rely on tests. Linking the kernel is opt-in.

- [Proof scope and assumptions](PROOF-STATUS.md)
- [Versioned input hashes](versions/)
- [Source distribution and licensing](SHED-RECIPE.md)
