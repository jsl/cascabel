# CSV import and PostgreSQL wire checks

This optional example uses two community libraries on x86-64 Linux. It leaves
the server, standard build and Shed dependency graph unchanged.

[contacts.rs](contacts.rs) uses [coilcsv](https://github.com/iluebbe/coilcsv)
to read a comma-separated UTF-8 sheet. It accepts one optional leading BOM,
requires the exact header `name,note` and returns the header and all rows.
A header alone is valid. Invalid input or a row with a different field count
returns `None`. The 64 KiB limit applies before parsing, including the BOM.
The parser materializes the whole table, so this limit bounds input bytes only.
Apply a separate body limit before buffering uploads. Formula-like values stay
intact. Check `formula_risk` before exporting untrusted data to a spreadsheet.

[main.rs](main.rs) checks a round trip through Cascabel's writer and compares
its PostgreSQL readers against [rattle-bytes](https://github.com/MacHatter1/rattle-bytes).
For a length-prefixed field, it commits the cursor only after the entire payload
is available. The comparisons vary the first two data bytes, offset and width.

## Run from the repository root

Set `RATTLE_CHECKOUT` to the pinned compiler's `rattle` directory as in
[building Cascabel](../../docs/building.md). Use a fresh disk-backed directory.

```sh
export RATTLE="$RATTLE_CHECKOUT/build/rattle"
export RATTLE_LIBRARY="$RATTLE_CHECKOUT/library"
export CASCABEL_SCRATCH="$HOME/cascabel-community-check"
mkdir -p "$CASCABEL_SCRATCH"
git clone --no-checkout https://github.com/iluebbe/coilcsv.git "$CASCABEL_SCRATCH/coilcsv"
git clone --no-checkout https://github.com/MacHatter1/rattle-bytes.git "$CASCABEL_SCRATCH/rattle-bytes"
python3 examples/upstream/check.py "$CASCABEL_SCRATCH/coilcsv" "$CASCABEL_SCRATCH/rattle-bytes"
```

Repeat the last command offline with both Git histories available. The script
extracts selected regular files from the exact revisions in [pins.txt](pins.txt)
and checks their SHA-256 digests. It uses no upstream build scripts. The local
executable runs with your permissions. This is an unproved interoperability test.
It grants no Shed admission or proof status.

Keep the upstream terms with any redistribution. The pins include coilcsv's
Apache-2.0 LICENSE and NOTICE (copyright 2026 the coilcsv authors) and
rattle-bytes' MIT LICENSE (copyright 2026 Rattle Bytes contributors).
