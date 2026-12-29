# cascabel_concurrency: proof status

`concurrency/src/lib.rt` is plain Rattle (`#![targets("x86_64-linux")]`). Every public
function is `#[total]`, with contracts against `concurrency/specs/Lib.antt` and proofs in
`concurrency/proofs/` (`Lib.antt`, `Lemmas.antt`, `Invariants.antt`, `Answers.antt`).

## Verdict

**The whole crate is proved (`proved`, 0 axioms, 0 unproved modules, 0 holes).**

```
LOGS=$CASCABEL_SCRATCH/concurrency-core/verify ./verify.sh //concurrency:cascabel_concurrency
| `//concurrency:cascabel_concurrency` | proved | none | none | 2s |
1 of 1 crates proved.
```

`concurrency/specs/` and `concurrency/proofs/` contain no `postulate`, `axiom`, `sorry`,
`admit`, or `?` hole. Contracts are locked in `concurrency/CONTRACTS.lock` (`78 items, 34 spec
definitions, 5 constants/types`, `lock.py concurrency --check` exits 0). Mutation check
(`tools/contracts/samples/mutate/concurrency.md`, 26 mutants): 24 killed, 1 refused without goal,
1 survivor (`deliver_next` `>=` → `>` at line 459, equivalent because `cursor ≥ head` leaves
`drop cursor events` empty just as `cursor > head` does).
**Superseded, do not quote these mutation counts** ([why](../tools/contracts/samples/README.md#mutate-is-superseded)).

## What is proved

| Area | Item | Proved contract / theorem |
|---|---|---|
| Lock hierarchy | `can_acquire`, `can_acquire_level` | `result ≡ specs.strict_lt held target` and `result ≡ specs.valid_edge held target` (`held < target && target ≤ 3`). |
| Lock hierarchy | `Level0`..`Level3` | Private constructors + ghost rank invariants (`level ≡ 0..3`); linear (no `Drop`, `Clone`, `Copy`). |
| Lock hierarchy | `HeldLock`, `acquire_lock`, `acquire_nested`, `release_lock` | Ghost invariant `(parent < level) × (level ≤ 3)`; `acquire_*` returns `None ↔ valid_edge ≡ false`; `release_lock` returns `parent < level`. Linear (no `Drop`). |
| Lock acyclicity | `proofs/Lemmas.antt` | `strict_lt_irrefl`, `strict_lt_asym`, `strict_lt_trans`, `lock_path_monotone`, `no_lock_cycle` (any non-empty valid lock path `lock_path start (mid ∷ rest) start ≡ false`). |
| Linear capabilities | `ReplyToken`, `begin_request`, `reply_req_id`, `send_reply` | Linear `ReplyToken` (no `Drop`), private field; `send_reply` returns `ReplyReceipt` with `req_id ≡ tok.req_id × status ≡ status`. |
| Linear capabilities | `TxToken`, `begin_tx`, `tx_token_id`, `commit_tx`, `abort_tx` | Linear `TxToken` (no `Drop`), private field; `commit_tx`/`abort_tx` return `TxOutcome` with `tx_id ≡ tok.tx_id` and `committed ≡ true`/`false`. |
| Write / Hub log | `HubLog`, `PendingOutbox`, `commit_write`, `finish_write` | `HubLog` ghost invariant `hub_log_ok head events` (`head ≡ length events` and `seqs_from 1 events`). `commit_write` assigns `seq = head + 1, ...`. `finish_write(..., false)` guarantees `result ≡ hub` (head and events unchanged, outbox dropped). |
| Subscriber delivery | `SubView`, `deliver_next`, `proofs/Lemmas.antt` | `SubView` ghost invariant `sub_view_ok cursor delivered` (`all_seq_le cursor delivered && strictly_increasing_seqs delivered`). `deliver_next` proves `sub_cfg`, `none_when` (`result ≡ None ↔ specs.next_match_index sub.old.all_channels sub.old.wanted_channel sub.old.cursor (drop sub.old.cursor hub.now.events) ≡ None`), `none_cursor` (`sub.new.cursor ≡ max sub.old.cursor hub.now.head`), `some_match` (matched event index, `result`, and updated `sub.new.cursor`), preserves monotonic `cursor`, keeps `delivered` strictly increasing in `seq` and in `hub.events`, and `same_order_on_common_events` proves two subscribers with strictly increasing logs cannot observe common events in opposite orders. |
| Reader snapshot | `WriteStep`, `stage_begin`, `stage_set`, `snapshot_read`, `commit_step`, `abort_step` | `snapshot_read` returns `(committed_version, committed_value)` unaffected by `stage_begin` / `stage_set` / `abort_step`; `commit_step` promotes `staged_value` atomically with `committed_version + 1`. |
| Cursor parsing | `parse_u64_strict`, `parse_cursor`, `format_cursor`, `round_trip_cursor` | `parse_u64_strict` matches `specs.u64_ok` / `specs.decimal`. `parse_cursor` ensures `Some c ↔ specs.cursor_ok text.now c` and `None ↔ specs.has_cursor text.now ≡ false`. `format_cursor` ensures `specs.format_cursor c`. `round_trip_cursor` proves `parse_cursor (format_cursor c) ≡ Some c` at the code level (plus `cursor_ok-format_cursor` in `Lemmas.antt`). |
| HTTP target helpers | `trim_ascii`, `split_target_spans` | `trim_ascii` ensures `result.now ≡ specs.trim_ascii text.now`. `split_target_spans` ensures `result ≡ specs.split_target_spec target.now` and `path_end ≤ query_start ≤ query_end ≤ length target.now`. |

## Enforced by types (observed refused by real Rattle `--unproved`)

`concurrency/broken/` holds six deliberately broken programs. `tools/agent/check concurrency --fast`
compiles each with `rattle build --unproved` and passes only if the compiler refuses it with exactly
one error that has every text in the program's `// expect:` lines: the message below and the source
lines it points at. The root `check-with-rattle.sh` reads the same lines.

- `broken/drop_reply.rt`: refused (`a value that can't be dropped is lost here`)
- `broken/double_reply.rt`: refused (`this value may have been moved`)
- `broken/drop_tx.rt`: refused (`a value that can't be dropped is lost here`)
- `broken/double_commit.rt`: refused (`this value may have been moved`)
- `broken/drop_lock.rt`: refused (`a value that can't be dropped is lost here`)
- `broken/bad_lock_order.rt`: refused (``expected `&Level1`, found `&Level2` ``)

## Tested, not proved

- `concurrency/tests/self_check.rs` (`208 passed, 0 failed` under real `rattle build --unproved`),
  including a differential check of `parse_cursor(trim_ascii(...))` against an independent
  reference parser matching `server/src/push.rs::Cursor::parse`.
- The Rust-dialect server runtime (`server/`) is not yet wired to `cascabel_concurrency` in this
  lane and remains tested only.
