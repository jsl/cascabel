# cascabel_ws: proof status

Date: 2026-12-18. Compiler: `$RATTLE_CHECKOUT` (the checkout the lane module points at),
Bazel 9.3.1.

## Verdict

**Every contract written in `src/lib.rt` is proved.** `bazel build //ws:cascabel_ws` exits 0. That
build checks the crate's contracts, its theorem and its typing. The theorem covers every `requires`,
`ensures`, loop invariant, ghost invariant, index and overflow obligation, and `#[total]`. No function
is marked `unproved`, nothing has `proved = False`, and no axiom or hole (`?`) is in `specs/` or
`proofs/` (`grep -rn 'postulate\|axiom\|sorry\|admit' ws/proofs ws/specs` finds nothing).

```
$ cd $CASCABEL_SCRATCH/proofs/cascabel-ws/module
$ bazel run //ws:cascabel_ws.dev -- --threads 8
cascabel_ws passes its trial, given --threads 8. Only a build checks the rest, and gives a verdict.
$ bazel build //ws:cascabel_ws
[49 / 51] Checking the theorem of //ws:cascabel_ws
INFO: Build completed successfully, 51 total actions          # exit 0
```

**What that does not cover.** Read this list before relying on the proof.

- **SHA-1 is not specified.** `sha1` promises only `length result ≡ 20`. Its proof shows the code has no
  overflow, reads no index out of range, and terminates. It does not show the digest is SHA-1. That
  rests on tests: the FIPS 180 vectors (`""`, `abc`, the 448-bit message, a million `a`s) in
  `tests/self_check.rs`. So `accept_key` is proved to return `None` exactly when the key is
  malformed, and when it returns a value, that value is 28 bytes of base64 that is safe in a header.
  The proof does not show the value is the RFC's hash. The RFC 6455 example
  (`dGhlIHNhbXBsZSBub25jZQ==` → `s3pPLMBiTxaQ9kYGzzhZRbK+xOo=`) is a test.
- **The specs are the reference.** Each functional clause is proved against `specs/Lib.antt`. A spec
  that misreads RFC 6455 would be proved faithfully. The frame layout (`header_bytes`), the 9-state
  UTF-8 automaton (`utf8_step`) and the close-code table were written from the RFC and Unicode §3.9.
  They are checked against independent code only by tests: header round trips, and a comparison of
  `is_utf8` with Rust's `str::from_utf8` on 41,472 sequences.
- **Not every public function has a contract.** The three small `Assembler` accessors (`new`,
  `in_progress`, `failed`) have no `ensures`. Their only obligation is the ghost invariant, which `new`
  establishes.
- **Only the codec is proved.** The socket shell is `server/src/ws.rs` and the server is Rust dialect
  and unproved. Those are covered by tests only. The self-check binary was not built proved: its calls
  to `encode_header` would need the test to show each header's `len < 2^63` and `opcode < 16`. The
  crate was proved, but the binary stops at that `requires`.

## Contracts, one by one

Each contract below is **proved and checked** by the build above.

| Function | Contract |
|---|---|
| `push_all` | `out.new ≡ out.old ++ bytes.now` |
| `sha1_block` (private) | `requires at + 64 ≤ length bytes`; safety only |
| `push_be32` (private) | appends 4 bytes |
| `sha1` | `length result ≡ 20` (safety and totality otherwise; see above) |
| `base64_char` | `requires v < 64`; `≡ specs.b64_char v`; result is in the alphabet |
| `base64_encode` | `≡ specs.base64 input` (functional); length `4·⌈n/3⌉` |
| `is_b64_char`, `is_known_opcode`, `close_code_ok`, `key_byte`, `header_size` | each `≡` its spec |
| `is_valid_key` | `≡ specs.valid_key key` (24 bytes, 22 alphabet, then `A/Q/g/w` + `==`) |
| `accept_key` | `None ↔ ¬valid_key`; 28 bytes; `header_safe` |
| `parse_header` | `bounds` (2 ≤ size ≤ len buf), `limit` (len ≤ max_payload), `rules` (`header_ok`: known opcode, len < 2^63, size of the shortest length form, control frames final and ≤ 125, an unmasked header carries a zero mask), `mask` (masked iff from the client), `exact` (the parsed bytes *are* `header_bytes h`, which writes the reserved bits as 0, so a frame with any reserved bit set is never a `Frame`), `codes` (refusals are 1002 or 1009), `complete` (every well-formed header within the limit is parsed as itself) |
| `encode_header` | `requires len < 2^63, opcode < 16`; `≡ specs.header_bytes h` |
| `server_frame` | `requires opcode < 16`; `≡ (128+op) ∷ len_bytes n ++ payload` |
| `unmask` | `≡ specs.unmask mask offset payload`; same length |
| `parse_close` | `nocode` iff empty; `Code c` → `close_code_ok c`; `Bad c` → 1002/1007 |
| `close_payload` | the two big-endian bytes |
| `utf8_step` | `≡ specs.utf8_step`; result ≤ 8 |
| `utf8_feed`, `is_utf8` | `≡ specs.utf8_run` / `specs.utf8_ok` |
| `Assembler` ghost invariants | `text` (text in progress: `utf8 ≡ utf8_run 0 buf`), `bounded` (`length buf ≤ max_message`), `idle` (kind ≤ 3; idle or failed → empty buffer) |
| `Assembler::push` | `message` (opcode 1/2, length ≤ max_message, text is UTF-8), `control` (8/9/10, ≤ 125), `fail` (1002/1007/1009) |

Together, `parse_header.exact`, `parse_header.complete` and `encode_header` say parsing and encoding
are inverse on well-formed headers. Together, `rules` and `complete` say the parser refuses exactly the
headers that RFC 6455 (as `header_ok` writes it) refuses.

## What it took

- The proofs are `proofs/Lemmas.antt` (base64 over a `drop`, base64's length and alphabet, the UTF-8
  automaton over `++`, and one step of the key check), `proofs/Answers.antt` (the `base64_encode` and
  `is_valid_key` loop steps and the 1- and 2-byte tails), `proofs/Invariants.antt` (loop invariants)
  and the default tactic in `proofs/Lib.antt`.
- Three code changes were made for the prover. None changed behaviour, and `tests/self_check.rs` still
  prints 42,147 checks with 0 failed after each.
  - In `sha1`, the block loop tests `padded.len() - at >= 64` on a slice, not `at + 64 <= data.len()`.
    The prover could not rule out overflow of the sum on a `Vec`.
  - `parse_header` and `encode_header` write the 64-bit length as eight explicit byte terms, not a
    shift loop. Linear arithmetic with constants closes it, and a loop invariant over shifts did not.
  - `Assembler` gained the ghost invariant `idle`. Without it the "new message" path could not show
    that the buffer it appends to is empty.

## Planted bugs the build refuses

`scripts/mutate.py` copies this crate into a second lane module
(`$CASCABEL_SCRATCH/proofs/cascabel-ws/broken`), plants one bug, and runs `bazel build`. It does this
for each of six bugs and passes only if every build fails. Output from the run on 2026-12-18 (25 s in
all):

```
REFUSED  parse_header accepts a 16-bit length that is not minimal
    goal returns-clause-rules, line 379 : ⟦(h : types.Header) → result ≡ types.Parsed.Frame h → specs.header_ok h ≡ true⟧ ...
    goal returns-clause-exact, line 379 : ⟦(h : types.Header) → result ≡ types.Parsed.Frame h → take h.size buf.now ≡ specs.header_bytes h⟧ ...
REFUSED  parse_header lets a fragmented control frame through
    goal returns-clause-rules, line 382 : ...
REFUSED  Assembler accepts text cut inside a character at the final fragment
    goal returns-clause-message, line 729 : ... (op ≡ 1 → specs.utf8_ok m ≡ true) ...
REFUSED  close_code_ok accepts 1005
    goal returns, line 489 : ⟦result ≡ specs.close_code_ok code⟧ ...
REFUSED  base64_char maps 62 to '-' (the URL alphabet)
    goal returns, line 170 : ⟦result ≡ specs.b64_char v⟧ ...
REFUSED  unmask restarts the key every 3 bytes
    goal loop-b-preserved, line 472 : unmask.loop-b { ... }
```

The first is the deliberate break the task asked for. Deleting the `len < 126 → 1002` check lets a
non-minimal 16-bit length through. The build names the two clauses that the bug breaks.

## How to re-check

The lane module is `$CASCABEL_SCRATCH/proofs/cascabel-ws/module`. It holds cascabel_core's lane
`MODULE.bazel` with the module renamed `cascabel_ws_lane`, plus the shared `.bazelrc` and
`.bazelversion` from `docs/building.md`. Its `ws` entry is a symlink to this
folder.

```sh
cd $CASCABEL_SCRATCH/proofs/cascabel-ws/module
bazel run //ws:cascabel_ws.dev -- --threads 8   # trial, about 8 s cold
bazel build //ws:cascabel_ws                    # the verdict
python3 $CASCABEL_ROOT/ws/scripts/mutate.py                  # planted bugs, about 25 s
bazel shutdown
```

Peak memory stayed well under the 10 GiB budget: the host showed 41 GiB available throughout.
