# cascabel_files: proof status

`files/src/` is plain Rattle (seven files, 1,978 lines, 115 `#[total]` functions, 51
`ensures` clauses; see Layout). Specs are in `files/specs/Lib.antt` (212 lines). Proofs are in `files/proofs/`
(four files, 317 lines: the tactic ruleset, lemmas, loop invariants and measures, and
three answers; 13 lemmas), with no axioms, no postulates, no holes and nothing marked unproved.
`files/store/` (`cascabel_files_store`) is the Rust dialect: no contracts, tested only.

## What the checker accepted

Run from a lane module that symlinks `files/`, `authz/` and `ws/`
(`$CASCABEL_SCRATCH/lanes/lib-files/proof/module`, with the shared `MODULE.bazel`,
`.bazelrc` and `.bazelversion`), following `docs/building.md`:

```
bazel run //files:cascabel_files.dev -- --threads 8
  cascabel_files passes its trial, given --threads 8.
bazel build //files:cascabel_files
  INFO: Build completed successfully                         (exit 0)
```

| Function | Proved (checked by `bazel build`) |
|---|---|
| every function | No index out of bounds, no arithmetic overflow, every loop terminates (`#[total]`, measures in `proofs/Invariants.antt`). |
| `matches_at`, `find` | `matches_at ≡ is_prefix pat (drop at buf)`. `find`: `Some i` is a match at `i ≥ from`, no match in `[from, i)`; `None`: no match at any `j ≥ from`. |
| `next_part` | `Got(p, next, _)`: `at ≤ p.start ≤ p.end ≤ len`, `at < next ≤ len`; **no delimiter starts anywhere in `[p.start, p.end)`** (sealed); the delimiter is at `p.end`; `p.start ≤ at + max_header_bytes + 2`. `NeedMore` only when `last` is false. |
| `Part` (ghost) | Every `Part` has a valid field name (`name_ok`), a safe display filename (`safe_name`), `start ≤ end`. |
| `parse` | `Ok ps → length ps ≤ max_parts`. |
| `display_name` | `safe_name result`: 1..100 bytes, all in `[A-Za-z0-9._-]`, first byte not `.`. |
| `is_field_name`, `is_name_byte` | `≡ name_ok` / `≡ safe_byte`. |
| `Digest` (ghost) | 32 bytes. `hex ≡ specs.hex bytes`. `from_hex` takes exactly 64 lowercase hex digits. |
| `Root::new`, `root_ok` | `None ↔ ¬root_ok`: absolute, bytes in `[A-Za-z0-9/_.-]`, no `/.` (so no `.`/`..` segment or hidden component), no trailing `/`. |
| `blob_path` | `result ≡ root ++ blob_tail digest` (`/aa/bb/<64 hex>`); `take (length root) result ≡ root` (under the root); `tail_ok` of the rest (only `[0-9a-z/-]`). |
| `blob_dir`, `temp_path` | `≡ root ++ dir_tail` / `≡ root ++ "/tmp/" ++ hex nonce`. |
| `sniff`, `is_png` .. `is_zip`, `is_text` | `≡` the spec's magic-byte table, in that order; text is non-empty, no control bytes but TAB/LF/CR, valid UTF-8. |
| `Kind::inline_safe` | `≡ spec`: only PNG, JPEG, GIF, WebP. |
| `content_disposition` | `disp_ok`; and if inline was not asked or the kind is not inline-safe, it starts with `attachment; filename="`. |
| `is_boundary`, `Boundary` (ghost) | `≡ boundary_ok` (1..70 bchars, no trailing space); `delim ≡ CRLF -- text`, `opening ≡ -- text CRLF`. |
| `KindSet::allows`, `with` | `≡ specs.allows`; `with` allows the added kind. |
| `accept` | `Ok a → sniff a.content ≡ Some a.kind`, `allows d.kinds a.kind`, `0 < length ≤ d.max_bytes`. |
| `Accepted` (ghost) | The same three facts hold of every `Accepted` that exists; only `accept` makes one. |

## Layout

Until 2026-12-19 the crate was one 1,918-line `src/lib.rt`. It is now a root and six
modules, each re-exported (`pub use MODULE::*`), so callers still write
`cascabel_files::NAME`:

| File | Lines | What |
|---|---|---|
| `src/lib.rt` | 270 | limits; byte helpers several modules share (`push_all`, `matches_at`, `find`, ...); the types contracts and specs cite as `types.NAME` (`Kind`, `KindSet`, `Part`, `Step`, `Accepted`) and `Limits` |
| `src/paths.rt` | 226 | hex, `Digest`, `Root`, `blob_path`, `blob_dir`, `temp_path` |
| `src/names.rt` | 70 | `is_field_name`, `display_name` |
| `src/kinds.rt` | 229 | sniffing, `Kind` and `KindSet` operations |
| `src/download.rt` | 104 | `content_disposition`, `DownloadHeaders` |
| `src/multipart.rt` | 650 | boundary grammar, `next_part`, `parse`, `encode` |
| `src/uploads.rt` | 429 | `UploadDecl`, `Uploads`, `accept`, `receive`, `receive_with_boundary` |

The types stay at the root because a type in a module is named `types.MODULE-NAME` in
contracts, which would have changed contract text; private fields stay private (a module sees
its ancestors' private items). Goal names now carry the module (`multipart-next_part`), so
`proofs/Invariants.antt` and `proofs/Answers.antt` use those names; no invariant or answer
changed otherwise. `tools/contracts/lock.py files` gives the same hash for every contract as
before (123 items, 39 spec definitions, 5 constants/types) once the module prefix of the keys
is ignored. Re-checked on 2026-12-19 with `tools/agent/check files --planted --write-status`:
every step passed (verified build of `//files:cascabel_files`, no axioms, no unproved
modules; 6 of 6 `broken/` demos; 10 of 10 planted bugs refused) and it wrote `status.json`.

Later that day `receive_with_boundary` was added (commit `3248961`): `receive` for a boundary
that was already read. The same command ran again on 2026-12-31, on commit `033ba6b`, and wrote
today's `status.json`: 121 of 121 items proved (120 before), 86,331 checks, 0 failed; 6 of 6
demos and 10 of 10 planted bugs refused.

## Planted bugs: the build must refuse each

The bugs are `planted.json` (`{name, file, old, new}`), read by `tools/agent/check files
--planted` and by `files/scripts/mutate.py`, which copies the crate into a second lane module
(`$CASCABEL_SCRATCH/lanes/lib-files/proof/broken`), applies one change, runs
`bazel build //files:cascabel_files`, and reports. Last run 2026-12-18, 10 of 10 refused:

```
REFUSED  next_part searches for the closing delimiter one byte late    `next_part` has goals ...
REFUSED  find skips its first position                                 `find` has goals ...
REFUSED  parse lets one part past max_parts                            `parse` has goals ...
REFUSED  display_name keeps a leading dot                              `display_name` has goals ...
REFUSED  display names may contain '/'                                 `is_name_byte` has goals ...
REFUSED  content_disposition serves any kind inline when asked         `content_disposition` has goals ...
REFUSED  sniff tries text before the magic numbers                     `sniff` has goals ...
REFUSED  hex digits above 9 are upper case                             `hex_digit` has goals ...
REFUSED  a boundary may contain ';'                                    `is_bchar` has goals ...
REFUSED  is_text forgets the control-byte check                        `is_text` has goals ...
```

Two earlier candidates were dropped and are not counted: a `blob_path` mutant was refused
only because `proofs/Answers.antt` names its steps (a structural failure, not a contract
failure), and a change to `is_token` (no contract of its own) was accepted, as it should be.

## Tested, not proved

- `files_check` (86,219 checks): sniffing and polyglots, 20,000 random display names,
  digests and paths (2,000 random digests stay under the root), headers incl. injection,
  boundaries, a malformed corpus with expected codes, boundary edge cases, 3,000 encode ->
  parse round trips compared with an independent reference reader, 20,000 mutation-fuzz
  rounds (every accepted body re-checked for sealed spans and compared with the reference),
  every prefix of 60 bodies through `next_part(last=false)`, a 64 MiB upload and 8 MiB of
  near-delimiters, declarations and `receive` error codes.
- `files_store_check` (112 checks): disk layout, atomic write leaves no temp files, dedupe,
  cross-tenant isolation, refcounted delete; 8 threads each on its own `Files::new` over
  `db.split()` saving identical and distinct content, then deleting it (main's test, kept);
  the same content saved, read back and deleted 25 times per handle on eight handles with a
  pause between blob and row, once over handles sharing the critical section (`Files::handle`:
  every saved upload reads back at once) and once over independent handles (converges once
  quiet; no orphaned blob, no temp file); a delete held exactly between another handle's `put`
  and its insert, shared and independent (the save reads back at once and later); a removal
  that takes effect and reports an error, held between the delete's count and its removal
  while a save completes (the delete still recounts and puts the bytes back); crash leftovers
  (`collect`, `clear_temp`, a later save restoring a vanished blob); tampered and missing
  blobs, describe.

## Open

- `display_name` has a safety property, not a functional spec (what it keeps is tested).
- `parse` restates only the count; the sealed property is proved per part in `next_part`
  and `parse` takes parts only from it, but the list-level clause is not written.
- `encode` is not proved to produce bytes `parse` accepts; the round trip is tested.
- `cascabel_files_store`: atomicity relies on the OS (`rename`, `fsync`). The blob-removal
  race (found on lane/writing-jobs, confirmed on main 2026-12-19 and fixed): each `Files` on
  its own `db.split()` had its own lock, so a delete of the last reference could remove the
  blob between another handle's `put` and its insert, leaving a committed reference without
  its blob. Measured on main before the fix, same test: the churn left 156, 164, 156 and 59 of
  200 saves unreadable right after `save` returned (four runs), and the deterministic case
  failed both checks (the reference never read back). After: 0 of 200 over shared handles;
  over independent handles 0 or 1 of 200 transiently (allowed there), every kept reference
  readable once quiet, and the deterministic case passes for both. Handles now share one
  critical section (`Files::handle`); for handles that do not (two processes), a save
  re-checks its blob after its reference commits and a delete recounts after removing
  (also when the removal reports an error) and puts the bytes back. The contract this needs
  from a `BlobStore` is in USAGE.md ("Save/delete ordering"). Residual, for unshared handles
  only: a read can briefly see `Missing`; a process that crashes between removing a blob and
  recounting, while another process's save of the same content committed in between, leaves
  that reference without its blob until the same content is saved again (`read` answers
  `files.store.missing`); a failed repair `put` in `save` returns the error with the
  reference committed; a concurrent save/delete/delete of the same content can leak an
  unreferenced blob (`collect` removes it). Tested, not proved (Rust dialect).
