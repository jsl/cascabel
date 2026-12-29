# Sample outputs

Every file here was produced by running the tools on this repository on 2026-12-18. What each
tool does and its limits: [docs/contract-tools.md](../../../docs/contract-tools.md).

| Folder | Command (from the repository root) |
|---|---|
| `surface/` | `python3 tools/contracts/surface.py core json db/schema examples/board --out tools/contracts/samples/surface` |
| `lock/*.CONTRACTS.lock` | `python3 tools/contracts/lock.py CRATE --lock tools/contracts/samples/lock/NAME.CONTRACTS.lock` |
| `lock/core-check-after-edit.txt` | `lock.py core --check` against `core.CONTRACTS.lock`, run on a scratch copy of `core` with `MAX_PAIRS` changed from 256 to 512 and `&& free_of 62 xs` removed from `specs.text_safe` |
| `diff/d0fcd8a..91fbcfd.md` | `python3 tools/contracts/diff.py d0fcd8a 91fbcfd core json` (real history: core and json before and after their proofs) |
| `lint/` | `python3 tools/contracts/lint.py CRATE --format md` |
| `mutate/` | superseded, see below |

## `mutate/` is superseded

**Superseded.** The script that made this did not check that the refused proof was the named
target's, and the log does not name the target. Do not quote these counts.

This holds for all eight reports in `mutate/`, for the run on `core` below, and for every count
in this repository that links here (some of those have no committed log at all). Nobody has shown
that the counts are wrong; the evidence does not show that they are right. The `.jsonl` files are
the unchanged record of the runs.

## Mutation run on `core`

Run in the lane module `$CASCABEL_SCRATCH/lanes/contract-tools/module` (PROVING.md setup, a
copy of `core` at `module/core`, the shared Bazel cache warm):

```sh
python3 tools/contracts/mutate.py core --module $CASCABEL_SCRATCH/lanes/contract-tools/module \
  --subdir core --target //core:cascabel_core \
  --fn push_text_escaped --fn is_valid_name --fn hex_value --fn is_header_value \
  --fn find_head_end --fn parse_u64 --fn split_lines --fn split_urlencoded \
  --report core.md --log core.jsonl
```

The unmutated copy built with exit 0 before the run and again after it. Each of the 193
mutants was one `bazel build //core:cascabel_core` (2.5 to 3.5 s each, about 10 minutes in all).
`core.md` was then rendered from the log with `--from-log`. `mutate.py` now makes the copy itself in
a module without a folder `core`, and refuses logs of this older form, which do not name their run.

| Mutants | Killed | of which by the proof only | Survived | Refused without a goal | Kill rate | Strict |
|---|---|---|---|---|---|---|
| 193 | 150 | 40 | 33 | 10 | 82% | 60% |

### Findings (core was not changed; these are recorded for its owners)

1. **`find_head_end`: the contract does not require finding the blank line.** It says that a
   returned index is in bounds and ends a blank line; it does not say that one is returned when
   there is one. 8 mutants survived the verified build, including the guard replaced by `false`
   (the body always returns `None`), the loop stopping one byte early (`i + 3` → `i + 4`), and
   the loop stepping by 2. A server with one of these bodies would not see a complete head.
   A completeness clause (`result ≡ None → no blank line in buffer`, or "the first one") would
   kill them.
2. **`split_lines`: the contract only bounds the spans.** 10 survivors: splitting at a byte
   other than CR or LF (`13`/`10` off by one, `==` → `!=`), never splitting (`bytes[i + 1]` →
   `bytes[i]`, which can't be both CR and LF), missing a CRLF at the very end (`i + 1 < len` →
   `i + 2 < len`), keeping the LF in the next line (`i += 2` → `i += 1`), and adding an empty
   final span (`start < len` → `start <= len`). The mutants that weakened the bounds check were
   all killed, by the bounds goals. `lint` flags the same function (`bounds-only-ensures`), and
   `core/PROOF-STATUS.md` describes the contract as bounds.
3. **`split_urlencoded`: the contract only bounds the pairs and their count.** 13 survivors:
   splitting at `'` or `%` instead of `&`, or at every byte but `&`; splitting key and value at
   `<` or `>` instead of `=`, or at the first byte that is not `=`; dropping the last pair
   (`i <= len` → `i < len`); emitting empty pairs (`i > start` → `i >= start`); a value that
   starts at the `=`; the next key starting one byte late or at the `&`; skipping the first
   byte. A query or form parser with any of these bodies verifies. Also flagged by `lint`.
4. **`hex_value`: 2 survivors, both equivalent** (`b >= 48` → `b > 48`, `48` → `49` in the
   first test). For `b = 48` both bodies give 0, through `b - 48` or through the final `else`.
   Not a weakness.
5. **Kills by the proof only (40).** Every failed goal was a loop invariant of the original
   proof. For `push_text_escaped`, `is_header_value` and `is_valid_name` these mutants plainly
   break the contract (for example escaping `'` instead of `&`), and the invariant is where it
   shows; the strict rate of 60% undercounts them. They are listed separately because this
   build cannot tell them from a mutant that a new proof would accept.
6. **Refused without a goal (10).** An early return or a dropped guard leaves `proofs/` naming
   loop steps that no longer fit (`find_head_end-given takes 1 level argument(s), 2 given`), or
   a tactic stops (`list a lemma about the terms that it did not look into`). These say nothing
   definite about the contracts.

`push_text_escaped`, `is_valid_name`, `is_header_value` and `parse_u64` killed every mutant.
