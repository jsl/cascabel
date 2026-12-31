# cascabel_http_stream: proof status

| Crate | Source | Dialect | Status |
|---|---|---|---|
| `cascabel_http_stream` | `src/lib.rt`, `decode.rt`, `encode.rt`, `framing.rt` | plain Rattle, every function `#[total]` | **proved** by `bazel build //http/stream:cascabel_http_stream`; 0 axioms, 0 holes, nothing marked unproved |
| `cascabel_http_stream_shell` | `shell/src/lib.rs` | Rust dialect, no contracts | safety passes its `.dev` trial; see `status.json` for the build |
| tests | `tests/self_check.rs`, `tests/loopback.rs` | Rust dialect | run by `tools/agent/check http/stream` |

Specs: `specs/Machine.antt` (the decoder as a byte-at-a-time state machine, and the encoder's
byte shapes), `specs/Framing.antt` (the request-framing rule, in words and as functions),
`specs/Theorems.antt`, `specs/RoundTrip.antt`. Proofs: `proofs/Lib.antt` (default tactic),
`proofs/Invariants.antt` (loop invariants), `proofs/Answers.antt` (four hand answers for
`same_bytes` and `feed`). The build checks the specs' theorems too (a false lemma planted in
`Theorems.antt` and in `RoundTrip.antt` was refused, 2026-12-19).

## What is proved (in words)

The decoder's state is modelled by `St`; `next d b` is one byte, `emit d b` the body bytes
that byte yields, `run`/`emitted` their folds over a list.

| Item | Contract or theorem |
|---|---|
| `step` | `d.new ≡ next d.old b` and `out.new ≡ out.old ++ emit d.old b`: the code is the machine. Each phase `next0..next12` likewise. |
| `feed` (whole, whole_output) | After `feed(d, input, out)`: `d ≡ run d0 input`, `out ≡ out0 ++ emitted d0 input` — feeding a slice equals running the machine over it. |
| `feed` (consumed, prefix, stops, first, progress) | Returns `k ≤ len input` with `d ≡ run d0 (take k input)`; `k < len` only when the decoder finished (done or refused); `run d0 (take (k-1) input)` is not finished, so `k` is exactly where the body ended and the bytes after it (a pipelined request) are left; if not finished at entry and input is non-empty, `k ≥ 1` (progress). |
| `feed` (bounded) | `total0 + bytes written ≤ max_total`: **nothing is emitted past the limit**, ever. Also `Decoder`'s ghost invariant `total ≤ max_total`. |
| `run-append`, `emitted-append` | `run d (xs ++ ys) ≡ run (run d xs) ys` and the same for output: **split independence** — any split of the input into `feed` calls gives the same state and bytes as one call. |
| `run-finished`, `emitted-finished` | A finished (done/refused) decoder takes nothing more and emits nothing. |
| `run-bounded`, `emitted-bounded` | From any state within the limit, the total and the emitted length stay within it. |
| `cap-run` | Every reachable state holding a chunk size has it `≤ max_chunk` (whichever digit would pass it is refused). |
| `round_trip` | For chunks each `≤ max_chunk` and `< 2^32`, and total `≤ max_total`: decoding `frames cs ++ last_chunk` (what the encoder writes) from the start ends `done` with exactly `concat cs` emitted. |
| `push_chunk`, `push_chunk_head`, `push_last`, `push_trailer`, `encode_body` | Write exactly `chunk_bytes`, `hex8 n ++ crlf`, `0 CRLF CRLF`, `trailer_line`, `frames ++ last_chunk`; refuse (writing nothing) a chunk `≥ 2^32` bytes, a zero-size head, or a trailer that fails `trailer_ok` (name a token and not forbidden, value text). |
| `request_framing` | `≡ specs.request_framing minor fields` — the declarative RFC 9112 §6 rule in `specs/Framing.antt`. |
| `Limits::new` | takes a `cascabel_http_body::BodyLimit`; `max_total ≡ limit.bytes` (so `max_total ≤ 2^50`, from `BodyLimit`'s invariant). |
| `Limits` setters | Clamp: `max_chunk` in `1..=2^40`, `max_line` in `32..=65536`, `max_trailers ≤ 256`. |
| totality | Every function is `#[total]`: it terminates and cannot panic (no overflow: sizes are guarded below `2^60` before `* 16`; `line + 1` only below `max_line`). |

## Compositional theorems (M6, `specs/Theorems.antt` & `specs/Framing.antt`)

- `specs/Theorems.antt`:
  - `run-concat` & `emitted-concat`: multi-chunk split equivalence over `List (List ℕ)` (`run_chunks` / `emitted_chunks` equal running over `concat_chunks`).
  - `stop_pos` lemmas (`stop_pos_le`, `stop_pos_split`, `stop_pos_run`, `stop_pos_emitted`, `stop_pos_stops`, `stop_pos_progress`, `stop_pos_first`, `stop_pos_append_finished`, `drop_stop_pos_append_finished`, `unfinished_phase_lt_13`): exact body-boundary split and preservation of pipelined trailing bytes.
  - `feed-split-conservation`: combined single-theorem summary of `run-concat`, `emitted-concat`, `stop_pos` split invariance, and trailing-byte preservation.
- `specs/Framing.antt`:
  - Fixed-length subset (`request_framing-fixed-length-subset`, `request_framing-fixed-length-minor-indep`, `request_framing-empty`, `request_framing-length-ok`, `request_framing-length-conflict`, `request_framing-length-bad`): when no `Transfer-Encoding` header is present, `request_framing` is minor-independent and agrees with fixed-length `Content-Length` resolution.
  - `request_framing-te-cl-conflict`: any request combining `Transfer-Encoding` and `Content-Length` is rejected.

## Planted bugs (`planted.json`): each refused by the verified build

`tools/agent/check http/stream --planted` applied each to a copy and ran the verified build:
**21 of 21 refused** (2026-12-19, on the lane branch; again 2026-12-19 on main a9f95bb after
the `BodyLimit` change). In that run, entry 10 removed the stop at a finished
decoder. The build had accepted that edit before `feed` gained its `first` clause.

Entry 10 now keeps the stop and changes the count when a call begins with a
finished decoder. It claims the whole nonempty slice instead of zero bytes.
The decoder stays finished for every prefix, so the `prefix` clause still holds.
The `first` clause rules out that count because the decoder was already finished
before the last byte claimed.

| # | Bug | File |
|---|---|---|
| 1 | size cap off by one (a chunk of exactly max_chunk refused) | `src/decode.rt` |
| 2 | size cap skipped on the first digit | `src/decode.rt` |
| 3 | hex overflow: no guard before size * 16 | `src/decode.rt` |
| 4 | more than 16 size digits accepted | `src/decode.rt` |
| 5 | bare LF accepted after chunk data | `src/decode.rt` |
| 6 | bare LF accepted as the end of a size line | `src/decode.rt` |
| 7 | emits one byte past max_total | `src/decode.rt` |
| 8 | chunk admitted past what is left of max_total | `src/decode.rt` |
| 9 | feed leaves the last byte of every slice (split-dependent) | `src/decode.rt` |
| 10 | feed takes bytes after the body ends | `src/decode.rt` |
| 11 | forbidden trailers miss Host | `src/decode.rt` |
| 12 | obsolete line folding in trailers read as a field | `src/decode.rt` |
| 13 | Transfer-Encoding with Content-Length accepted | `src/framing.rt` |
| 14 | Transfer-Encoding in HTTP/1.0 accepted | `src/framing.rt` |
| 15 | chunked twice accepted | `src/framing.rt` |
| 16 | final coding not checked | `src/framing.rt` |
| 17 | differing Content-Length values accepted | `src/framing.rt` |
| 18 | obsolete line folding in a header value not refused | `src/framing.rt` |
| 19 | encoder writes a wrong size digit | `src/encode.rt` |
| 20 | encoder writes an empty chunk (which ends the body) | `src/encode.rt` |
| 21 | encoder accepts a forbidden trailer | `src/encode.rt` |

## Type facts (the compiler, `broken/`)

`Decoder` and `Limits` fields are private: no decoder can be built mid-chunk, past its limit,
or with an unclamped limit, and its byte count can't be rewound; `Limits::new` takes a
`BodyLimit`, not a number (`broken/*.rs`, 5 demos).

## Tested, not proved

- The 15 refusals' *names* and statuses (`Error::code`, `status`): self-check vectors.
- That the machine is RFC 9112 §7.1 — the spec is my reading; the self-check compares it with an
  independently written recursive-descent reference decoder on a mutation corpus (9000
  mutations, all agreeing) and 32 hand vectors.
- The shell (`ChunkedReader`, `ChunkedWriter`): loopback harness. The harness's own head
  reading and body planning (`tests/loopback.rs`, `mod test_head`) are test-only and were moved
  out of the shell so no library offers a second way to read a request head.

## Open

- **Unwired:** the server does not use these crates; they are on no request path. Main answers 501 to any
  `Transfer-Encoding`. The single intended call site of `request_framing` is
  `server/src/http.rs` `body_length` (docs/streaming.md §8); until that patch lands,
  `request_framing` must not be called beside main's rule.
- Multipart parsing in windows over a stream (docs/streaming.md §7) is designed, not proved.
- No `CONTRACTS.lock` (not created, by instruction; a person approves contracts first).
