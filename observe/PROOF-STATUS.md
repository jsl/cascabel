# cascabel_observe: proof status

Date: 2026-12-18. Compiler: `$RATTLE_CHECKOUT` (the checkout the lane module points
at), Bazel 9.3.1, following `docs/building.md`.

## Verdict

**Every contract and ghost invariant written in `src/*.rt` is proved and checked**, with no
axiom, no hole, no `postulate`, and nothing marked `unproved` (`BUILD.bazel` lists none;
`grep -rn 'postulate\|axiom\|sorry\|admit' observe/proofs observe/specs` finds nothing, and no
`?` hole is left: the only `?` is in the name `get_elem?`).
Every plain-Rattle function in the crate, with or without a contract, is also proved free of
out-of-bounds indexing, overflow and bad casts, and each `#[total]` one to end without panicking.

```
$ observe/scripts/prove.sh $CASCABEL_SCRATCH/lanes/lib-observe/out/proof
cascabel_observe passes its trial, given --threads 8. Only a build checks the rest, and gives a verdict.
ERROR: .../json/BUILD.bazel:7:15: Checking the theorem of //json:cascabel_json failed
VERDICT: proved (own checks; build blocked upstream by cascabel_json)
```

**Update.** The block described below is gone: `//json:cascabel_json` is proved
([json/PROOF-STATUS.md](../json/PROOF-STATUS.md)), and the recorded release run lists `//observe:*` as
proved ([docs/guarantees.md](../docs/guarantees.md)). `status.json` still holds the older result,
`blocked`, until `tools/agent/check observe --planted --write-status` writes it again. The rest of this
section describes the run of 2026-12-18.

**Read this before quoting the verdict.** `bazel build //observe:cascabel_observe` exits 1,
and the only failed action is **cascabel_json's own theorem**: its `decode`/`decode_with`
`accepted`/`rejected` clauses are open upstream (`json/PROOF-STATUS.md`), and building any crate
that depends on cascabel_json builds that theorem. cascabel_observe's contracts, theorem, `.tests`
theorem and typing all pass in the same build (`--keep_going`; none of them reads cascabel_json's
theorem, checked by `bazel aquery` in `prove.sh`). The `.dev` trial, which checks the crate
alone, exits 0. So there is no exit-0 verdict until cascabel_json's decode goals close. This
crate uses only `push_string` from cascabel_json, whose contract is among those proved there.

The IO shell, `//observe/shell:cascabel_observe_shell` (Rust dialect, no contracts), also
passes its own checks in that build: the dialect's safety proof, with one goal (`getrandom`'s
buffer is non-empty) closed by the default tactic in `shell/proofs/Lib.antt`. That says nothing
about what it does, only that it is memory-safe; `unwrap` on a lock can still panic.

## Contracts, one by one

Each row is **proved and checked** by the build above (`status.json` lists the 58 entries).

| Function or type | Contract |
|---|---|
| `Line` (ghost) | `specs.printable body`: every byte is 32 to 126. Built only in `line.rt` (`render`, `render_error`, `render_log`, `render_dropped`); each construction site proves it. **Log injection is unwritable**: no line has a newline, carriage return, other control byte, DEL or non-ASCII byte. |
| `Line::body`, `Line::write_to` | the body; the body plus exactly one `10` |
| `push_text` | `out ++ json_string (sanitize text)` (cascabel_json's `encode_string` of the text with bytes above 127 as `?`), and printable in, printable out |
| `push_byte`, `push_key`, `push_flag`, `push_u64`, `push_i64`, `push_head`, `push_request`, `push_public`, `push_arg`, `push_fields` | printable in, printable out (`push_byte` requires a printable byte; `push_all` is `out ++ bytes`) |
| `ascii_only` | `≡ specs.sanitize text` |
| `redacted` | `omit`: `Omit` gives `[redacted]`; `secret`: a secret value with any redaction but `Fingerprint` gives `[redacted]`; `fingerprint`: 12 bytes; `prefix`: a personal `Prefix n` gives `specs.prefix n bytes` |
| `prefix` | `≡ specs.prefix n bytes` (the first `min n 4` bytes, letters and digits kept, the rest `*`, then `...`); length ≤ 7 |
| `mask`, `name_byte`, `id_byte`, `code_byte` | each `≡` its spec |
| `name_ok`, `id_ok`, `code_ok` | each `≡` its spec (lengths and alphabets) |
| `RequestId` (ghost) | `specs.id_ok text`: 8 to 64 of `A-Z a-z 0-9 - _` |
| `RequestId::from_random` / `parse` / `text` | 32 bytes / `None ↔ ¬id_ok` / the text, which is `id_ok` |
| `Hidden::reveal` | the bytes (crate-private; `redacted` is its only caller) |
| `check_labels` | `Ok n → 1 ≤ n ≤ 64` |
| `Counter`, `Gauge` (ghost) | `length values ≤ 64`: **at most 64 series per metric**, fixed when declared |
| `Counter::series`, `Gauge::series` | `≤ 64` |
| `Bounds` (ghost), `Bounds::new`, `increasing` | bounds strictly increasing, 1 to 32 of them; `Ok b → b.bounds ≡ bounds`; `≡ specs.increasing` |
| `bucket_index` | `≡ specs.bucket bounds v` (how many bounds are below `v`), `≤ length bounds` |
| `Buckets` (ghost) | `length counts ≡ length bounds + 1` and **`specs.sum counts ≡ total`** |
| `Buckets::observe` | accepted: `total + 1` and `counts ≡ specs.bump (specs.bucket bounds v) counts`; refused (count at 2^64 − 1): nothing changes. No count overflows. |
| `Buckets::cumulative` | `≡ specs.running 0 counts` (so its last value is the total) |
| `zeros`, `zeros_i64`, `push_all_u64` | lengths, sum 0, append |
| `health_status` | **`503 ↔ specs.any_down critical ok`** (a critical check failed or has no result), else 200 |
| `Buffer` (ghost), `Buffer::new/push/drain/len/capacity/dropped` | `length lines ≤ capacity ≤ 65536`; `push` keeps the line iff there is room, otherwise leaves the lines unchanged and the drop count `inc_sat`; `drain` returns the lines and the count and empties both |

## Planted bugs the build refuses

`scripts/mutate.py` copies the crate into a second lane module
(`$CASCABEL_SCRATCH/lanes/lib-observe/broken`), first builds it unchanged as a control (it
must pass its own checks), then plants one bug at a time and runs `bazel build`. Run on
2026-12-18: **13 of 13 refused** (`$CASCABEL_SCRATCH/lanes/lib-observe/mutate2.log`).

```
REFUSED  push_text writes the text without escaping it (log injection)
    goal returns-clause-printable, line 77 : ⟦specs.printable out.old ≡ true → specs.printable out.new ≡ true⟧
REFUSED  render_log writes a field name raw into the line        goal loop-i-preserved, line 497
REFUSED  a secret with a prefix redaction shows its first bytes   goal returns-clause-secret, line 278
REFUSED  a secret with a length redaction shows its length        goal returns-clause-secret, line 282
REFUSED  prefix forgets the 4-byte cap                            goal loop-i-init, line 307
REFUSED  mask lets punctuation through                            goal returns, line 328
REFUSED  a request id may contain a space                         goal returns, line 231
REFUSED  bucket_index puts a value equal to a bound in the next bucket   goal loop-i-preserved, line 336
REFUSED  observe counts in the bucket but not in the total        goal invariant_of-self (the tally), line 381
REFUSED  cumulative counts restart at every bucket                goal loop-c-preserved, line 410
REFUSED  a label set may have 1,000 values                        goal returns (n ≤ 64), line 90
REFUSED  health counts a missing check result as passing          goal loop-i-preserved, line 76
REFUSED  the buffer keeps a line past its capacity                goal invariant_of-self, line 56
```

## Open (not proved)

- **That a line is valid JSON.** Proved: every string in it is cascabel_json's encoding, and
  every byte is printable. Not proved: that the whole line equals `Grammar.encode` of a JSON
  object (so that cascabel_json's grammar accepts it). The structure is fixed punctuation around
  those strings and decimal digits; it is tested (every one of 6,000 random lines and every
  `describe_json` output decodes with `cascabel_json::decode` to the expected keys).
- **That numbers are written in decimal correctly.** `push_u64`/`push_i64` are proved printable
  and safe (no overflow, including `i64::MIN`), not equal to a decimal spec; tested against
  `format!` on 6,000 random values and the extremes.
- **`Event::declare`, `ErrorDecl::declare`, `HealthDecl::declare`, the metric `declare`s and
  `expose`** have no `ensures` (they are proved safe only). Their checks are tested.
- **That `Fingerprint` is HMAC-SHA-256.** Proved: 12 bytes (from cascabel_authz's `Hmac::tag`
  and `hex_encode` contracts). That it is the HMAC is tested against a reference in the
  self-check, and HMAC itself in cascabel_authz's tests.

## Tested only

`tests/self_check.rs` (`observe_check`): **266,374 checks, 0 failed**. Among them: 6,000 random
events with hostile bytes (controls, quotes, backslashes, bytes above 127) in every personal
and secret field, each line decoded and compared field by field with a reference; no run of
five letters or digits of a hidden value appears in any line; a forged-line attack; every
refusal and its code; 2,500 request-id cases against a reference; 400 random histograms
against a reference; 3,000 health cases; the buffer's drop policy; the logger under 4 threads
(1,000 whole lines); the exposition text; `describe_markdown` and `describe_json`.

## Trusted

- The Rattle compiler and checker, AnTT, and the standard library's contracts.
- cascabel_json's `push_string` contract (proved there) and cascabel_authz's `Hmac::tag` and
  `hex_encode` contracts (proved there); that SHA-256 and HMAC are those functions (tested there).
- The shell (`shell/src/lib.rs`): sinks, the clock, `getrandom`, the registry, `describe`. It
  is proved memory-safe by the dialect and tested; it has no contracts.
- That an app marks personal data as `personal`: a value passed as `uint` or a `code` literal
  is public by declaration. The reviewer reads that in `describe_markdown`.

## How to re-check

```sh
OUT=$CASCABEL_SCRATCH/lanes/lib-observe/out MUTATE=1 observe/check-with-rattle.sh
# or step by step:
observe/scripts/prove.sh $CASCABEL_SCRATCH/lanes/lib-observe/out/proof   # trial + build, about 10 s warm
cd $CASCABEL_SCRATCH/lanes/lib-observe/out/proof && bazel run //observe:cascabel_observe.dev -- --threads 8
python3 observe/scripts/mutate.py                                             # 13 planted bugs, about 2 min
bazel shutdown                                         # in each module used
```

The warm `.dev` trial takes about 1.6 s; a build after an edit about 5 s.
