# cascabel_http_body: proof status

| Crate | Source | Dialect | Status |
|---|---|---|---|
| `cascabel_http_body` | `src/lib.rt` | plain Rattle, every function `#[total]` | **proved** by `bazel build //http/body:cascabel_http_body` (24 of 24 contracted functions); 0 axioms, 0 holes, nothing marked unproved |
| tests | `tests/self_check.rs`, `tests/backpressure.rs` | Rust dialect | run by `tools/agent/check http/body` |

Specs: `specs/Lib.antt` (re-exporting `Ops` and `Theorems`), `specs/Ops.antt` (`min`, `clamp`),
`specs/Theorems.antt` (M6 compositional theorems over `PipeSt`, checked by `bazel build //http/body:cascabel_http_body`).
Proofs: `proofs/Lib.antt` (the default tactic, `auto`; no hand answers were needed). The contracts
are arithmetic over the fields of `Pipe` and `BodyLimit`, so the claims below are read off
`src/lib.rt` directly.

## What is proved (in words)

| Item | Contract |
|---|---|
| `Pipe` (ghost invariant `ok`) | `consumed ≤ received ≤ declared ≤ limit ≤ CEILING`, `received ≤ consumed + capacity`, `1 ≤ capacity ≤ MAX_CAPACITY`, for every pipe (checked at `open` and after every `&mut` method) |
| `BodyLimit` (ghost invariant) | `bytes ≤ CEILING`; `new` clamps (`min bytes CEILING`), `tighter` is `min` |
| `buffered_limit` | result ≤ route limit; `head_len + result ≤ max_request_bytes`, or result = 0 |
| `stream_capacity` | `Err TooLarge` iff `max_request_bytes ≤ head_len`; `Ok c` → `1 ≤ c`, `head_len + c ≤ max_request_bytes`, `c ≤ MAX_CAPACITY`, `c ≤ wanted` or `c = 1` |
| `Pipe::open` | `Err TooLarge` iff `limit < declared`; `Ok p` → nothing received or consumed, capacity `clamp 1 MAX_CAPACITY` |
| `Pipe::credit` | `received + credit ≤ declared`, `received + credit ≤ consumed + capacity`, and equal to one of the two (maximal) |
| `Pipe::wants_read` | `true` → below both bounds; `false` → complete or buffer full |
| `Pipe::accept` | `Ok` → `received` grows by exactly `n`, nothing else changes; `n` within both bounds → `Ok`; `Err Overrun` → pipe unchanged; no other result |
| `Pipe::consume` | `consumed` grows by the result; result ≤ `n`; result = `n` or everything buffered was taken; nothing else changes |
| `is_complete`, `is_drained` | iff `received = declared`, iff `consumed = declared` |
| `end_of_input` | `Ok` iff `received = declared`; below it → `Err Truncated` |
| `reservation` | `min declared capacity`, and `received ≤ consumed + reservation` |
| `Error::status` | 413, 500 or 400 |
| totality | every function is `#[total]`: no overflow (sums stay below `2^51`), no panic |

## Compositional theorems (M6, `specs/Theorems.antt`)

- `pipe-credit-conservation`: `buffered + credit ≤ capacity`, `received + credit ≤ declared`, and exact credit/buffer/remaining updates across `accept` and `consume`.
- `pipe-schedule-conservation`: over any valid `List PipeOp` schedule from `Pipe::open`, exact 3-way partition (`consumed + buffered + remaining = declared`), exact accepted/consumed totals, monotonic bounds, and `buffered ≤ min declared capacity`.
- `pipe-completion-and-truncation`: `end_of_input` iff `received = declared` / `remaining = 0` (`Err Truncated` iff `received < declared`), `drained → complete`, and complete pipe gives `credit = 0`, `wants_read = false`, `Overrun` on positive accept, and drainable remaining buffer.
- `pipe-accept-partition-equiv` & `pipe-consume-partition-equiv`: splitting accepts (when sum fits in credit) or consumes into arbitrary sequences is equivalent to one combined call.
- `buffered_limit_open` & `route_budget_pipe_bound`: composing `buffered_limit` with `Pipe::open` enforces route and total request budget bounds.
- Concrete `refl` witnesses for open, complete schedule, early EOF truncation, overrun after complete, accept/consume partitioning, and route/budget saturation.

## Planted bugs (`planted.json`): each refused by the verified build

`tools/agent/check http/body --planted` applied each to a copy and ran the verified build:
**15 of 15 refused** (2026-12-19, main a9f95bb), each by a goal of the function it changed.

| # | Bug | Refused by |
|---|---|---|
| 1 | open accepts a length one above the limit | `open` invariant of the result |
| 2 | open lets a zero capacity through | `open` invariant of the result |
| 3 | credit ignores the buffer | `credit` clause `buffer` |
| 4 | credit ignores the declared length | `credit` clause `declared` |
| 5 | accept takes one byte past the credit | `accept` invariant of `self` |
| 6 | accept records fewer bytes than read | `accept` clause `took` |
| 7 | consume hands on bytes never received | `consume` overflow goal (unbounded `consumed`) |
| 8 | wants_read ignores a full buffer | `wants_read` clause `go` |
| 9 | end_of_input accepts a truncated body | `end_of_input` clause `complete` |
| 10 | is_complete one byte early | `is_complete` |
| 11 | reservation is the capacity for a smaller body | `reservation` |
| 12 | buffered_limit ignores the head | `buffered_limit` clause `budget` |
| 13 | stream_capacity ignores the budget | `stream_capacity` clause `room` |
| 14 | BodyLimit::new does not clamp | `BodyLimit::new` invariant |
| 15 | tighter keeps the larger | `tighter` |

## Type facts (the compiler, `broken/`)

`Pipe` and `BodyLimit` fields are private: no pipe can be built past its bounds, its counts can't
be rewound, and a limit is always a clamped `BodyLimit` (4 demos, each refused with its error).

## Tested, not proved

- `tests/self_check.rs`: hand cases and 2000 random read/consume schedules against the
  invariant (37 checks).
- `tests/backpressure.rs`: the loop over TCP with main's head functions (11 checks; see
  docs/streaming.md §7).

## Open

- **Unwired:** not called by the server; the integration is designed in docs/streaming.md §6.
- No `CONTRACTS.lock` (by instruction; a person approves contracts first).
