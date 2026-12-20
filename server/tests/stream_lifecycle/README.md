# Stream lifecycle conformance suite

Executable cases for what happens to **open** event streams (SSE and WebSocket,
DESIGN-SERVER-CALLS.md §5.3 and §15) when a stream is unsubscribed, resumed from a stale
cursor, when the member's membership changes, and when their session is revoked. It turns
the findings of a downstream app's stream probe into synthetic, app-free regression cases.

Every case is one of three kinds (`cases.json` is the single source of truth):

| Kind | Meaning | Graded |
|---|---|---|
| `guarantee` | Documented behaviour; the `source` field cites where. | holds → `PASS`, else `FAIL` |
| `limit` | Documented limit an app has to design around (not an authorisation guarantee). Asserted so a change is noticed. | holds → `LIMIT`, else `LIMIT-CHANGED` (fails) |
| `gap` | A desired change the framework does not provide yet (REVOCATION-DESIGN.md). | absent → `KNOWN-GAP`, holds → `XPASS` (fails until the manifest and docs are updated) |

A known gap is **never** reported as a pass, and the run does not exit 0 while one is open.
No gap is open today: the nine former gaps (`H-U2`, `*-U2`, `*-M1`, `*-M2`, `*-V1`) are
guarantees since `Outbox::end_streams` and the ending `Hub::unsubscribe` (push.rs, plus the
router/transport change that records the subject and closes finished streams).

## Run

```sh
export RATTLE_CHECKOUT=/abs/path/to/rattle/checkout     # contains build/rattle and library/
OUT=/abs/scratch/stream_lifecycle RATTLE_FLAGS="--threads 4" PYTHON=/usr/bin/python3 \
    server/tests/stream_lifecycle/run.sh
```

- Builds `probe.rs` with `rattle build --unproved` (types and linearity only, like
  `server/check-json-number.sh`) into `$OUT`, then runs the in-process hub checks
  (`--hub-check`), then the live cases (`client.py`) against the real `cascabel::serve` on
  `127.0.0.1:$PORT` (default 39210) and, for the restart cases, a second process on `$PORT2`
  (default 39211). Ports outside 39210–39299 are refused by the script, the client and the
  server. Every server is stopped by PID. `BUILD=0` reuses the binary.
- Exit status: **`0` all guarantees hold and no gap is open (today's result)**; `3` guarantees
  hold but known gaps are open; `1` a guarantee failed or a limit changed; `2` a gap
  closed, a case did not run, or a case is unknown. `ALLOW_KNOWN_GAPS=1` maps `3` to `0` for a
  lane that tracks gaps separately; it prints that the gaps are still open.
- About 35 s on loopback (34–35 s measured, build included); timing assumes heartbeats of 400 ms (set in `probe.rs`).

## Files

| File | What |
|---|---|
| `cases.json` | Every case: id, kind, title, source. |
| `probe.rs` | Synthetic Rattle-dialect server (secure router, two channels, test-only control routes) and `--hub-check`. |
| `client.py` | Raw-socket SSE and WebSocket client (masks frames, answers pings); prints `RESULT` lines. Standard library only, `python3 -I`. |
| `grade.py` | Grades `RESULT` lines against `cases.json`; `--self-test` checks the grader's own exit codes. |
| `run.sh` | Build, run, grade. |
| `REVOCATION-DESIGN.md` | The proposed smallest typed operation that would close the gaps. |

## Cases

`H` = in-process hub (no sockets), `S` = SSE, `W` = WebSocket. S and W run the same steps.

| Area | Guarantees | Limit | Gaps (desired) |
|---|---|---|---|
| Unsubscribe | `H-U1` `*-U1` delivery stops; `H-U2` `*-U2` the stream **ends** (final `hb` at its safe cursor, then EOF / close 1000); `H-U3` `*-U3` resume from that cursor replays exactly; `H-U4` drop unsubscribes; `H-C1` the slot is free at once | | |
| Stale resume | `H-R1..5`, `*-R1..7`: exact replay; another epoch, ahead of head, unparsable, older than the ring, no cursor → `resync`; wrong hash → `stale` + close (WS 1008); restart → new epoch, `resync` | | |
| Membership | `*-M1`, `*-M2` the removing write ends the member's open streams (final `resync`, then EOF / close 1000); `*-M3` removed member reconnecting on an `allow`-checked channel → `denied`; `*-M5` other members unaffected; `*-M6` re-admitted member admitted; `*-M7` slots freed before the write returns; `*-M8` the same principal number in another account is not matched; `*-M9` `EndStreams::on` ends only that channel's streams | `*-M4` `channel_for` (collection rule) admits a removed but signed-in member | |
| Revocation | `*-V1` the revoking write ends the principal's open streams; `*-V2` revoked cookie → `denied` on reconnect; `*-V3` guarded read → 401; `*-V4` other principals unaffected | | |

## Harness-only shortcuts (not API recommendations)

- `/unsub?id=N` calls `Hub::unsubscribe(N)` with an id the **client infers** by counting the
  streams it opened (hub ids start at 1; refused handshakes do not subscribe). No framework API
  returns a stream's id; that absence is part of the finding. The proposed operation takes a
  verified subject instead and needs no id.
- Identity is synthetic: `POST /login?p=N[&a=A]` mints a session for principal N in account A
  with no password. `/kick`, `/kick_seat` and `/revoke` are guarded writes (the caller's
  `Allowed::tenant` names the account) registered with `dangerously_skip_csrf` because the
  scripted client sends no CSRF token; the other control routes take no cookie. Loopback only.

## Limitations

- Timing-based: heartbeats 400 ms; "ended" means seen within three heartbeats plus 0.6 s. A
  heavily loaded host can produce false gaps or failures; rerun before acting on one.
- A scripted client, not a browser: `EventSource` reconnect/backoff and the runtime's
  WebSocket→SSE fallback are not exercised.
- Unproved build (`--unproved`). No Bazel, no proofs.
- Not covered: `Audience::Tenant`, lag overflow, `session_check` (account epochs), multiple
  processes, the reactor-less thread transport.
- Not covered: a handshake racing a revoking write (REVOCATION-DESIGN.md, "Race semantics").
  The session is still verified before the state read lock is taken, so a revocation landing
  between that check and the subscribe can leave one stream open until reconnect.
- `*-M8` alone proves nothing (it also holds when nothing is ever ended); it is meaningful
  together with `*-M1`/`*-M2` in the same run.
