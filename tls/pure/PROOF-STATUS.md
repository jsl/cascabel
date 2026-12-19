# cascabel_tls_pure: proof status

Date: 2026-12-18. Compiler: `$RATTLE_CHECKOUT` (the checkout that `.bazelrc.user`
overrides to), Bazel 9.3.1.

## Verdict

**Every contract in `src/lib.rt` is proved** with the default tactic (`proofs/Lib.antt`: `auto`,
`with_lists`, `with_elements`). There are no hand-written answers, holes or axioms.

```
$ bazel run //tls/pure:cascabel_tls_pure.dev
cascabel_tls_pure passes its trial. Only a build checks the rest, and gives a verdict.
$ bazel build //tls/pure:cascabel_tls_pure
INFO: Build completed successfully, 51 total actions      # exit 0
```

| Function | Clauses |
|---|---|
| `classify(code) -> Kind` | `none`: None ↔ code 0. `certificate`: Certificate ↔ 20 ≤ code ≤ 23 |
| `handshake_step(error, wants_write, handshaking) -> Step` | `send_first`: wants_write → Send. `done`: Done → no error, not handshaking, nothing to send. `receive`: Receive → no error and handshaking. `fail`: Fail ↔ error and nothing to send |
| `clamp(reported, limit)` | `result ≤ limit`; exact when `reported ≤ limit` |
| `room(held, cap)` | `held + result ≤ cap` (or 0 when over); exact when `held ≤ cap` |
| `next_piece(remaining, max)` | `≤ remaining`, `≤ max`, and positive when both are (progress) |
| `time_left(deadline, now)` | 0 once passed, else `result + now ≡ deadline` |
| `phase_encrypted(phase)` | `result ≡ true ↔ phase ≡ ClientPhase::Encrypted` |
| `phase_can_write(phase)` | `result ≡ true ↔ phase ≡ ClientPhase::Encrypted` |
| `phase_after_handshake(phase, step)` | `Encrypted` only on `Step::Done` (or already `Encrypted` if not `Fail`); `Closed`/`Failed` never encrypt; `Step::Fail` never encrypts |
| `phase_on_close(phase)` | `result ≢ ClientPhase::Encrypted` |
| `phase_on_error()` | `result ≢ ClientPhase::Encrypted` |

All are `#[total]`.

## Mutants (each refused by `bazel build`, 2026-12-18)

1. `handshake_step` sends only while handshaking (`wants_write && handshaking`): goals of `handshake_step`.
2. `handshake_step` ignores the error (`error == 99`): goals of `handshake_step`.
3. `clamp` off by one (`reported <= limit + 1`): goals of `clamp`.
4. `next_piece` returns 0 for a short remainder: goals of `next_piece`.
5. `classify`'s certificate range runs to `OTHER`: goals of `classify`.

## What this does not cover

- The shell that calls these (`tls/src/lib.rs`) is Rust dialect and unproved. That `accept` only
  returns a `TlsStream` after `Step::Done` is true of its code by reading it, and is tested. It is
  not proved.
- `handshake_step` is proved against its inputs. That they are rustls's real state rests on the
  foreign functions (`tls/AXIOMS.md`).
- The error codes must match `tls/rust/src/lib.rs`. A self-check tests that; nothing proves it.
