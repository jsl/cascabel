# cascabel_flash: proof status

`flash/src/*.rt` is plain Rattle (7 modules, 1,436 lines; the largest is `lib.rt`, 346 lines).
Specs are `specs/Lib.antt`; the answers are `proofs/` (the default tactic, three loop
invariants, five list lemmas, two hand answers). There are **no axioms, no postulates, no holes,
and no module is marked unproved** (`BUILD.bazel`). Dependencies: `cascabel_core` and
`cascabel_crypto`, both proved crates; the crate does not depend on `//json`, so its verdict is
its own. There is no shell: `describe` is plain Rattle too. `tests/self_check.rs` and
`examples/minimal.rs` are Rust dialect, tested, not proved.

## What the checker accepted

Run on 2026-12-19 in the worktree `$CASCABEL_ROOT` (branch `lane/request-authority`, base `3573411`):

```
CASCABEL_AGENT_OUT=$CASCABEL_SCRATCH/request-authority/flash ./flash/check-with-rattle.sh
  build      passed  11 crates stepped, 3 binaries linked
  selfcheck  passed  3 self-check binaries, 1179 counted checks, 0 failed
  broken     passed  9 of 9 must-not-compile demos refused with the expected error
  verify     passed  1 of 1 targets proved (verify.sh //flash:cascabel_flash, 86 of 86, axioms: none, unproved modules: none)
  planted    passed  23 of 23 planted bugs refused by the verified build
  contracts  passed  0 lint warnings
```

`status.json` is that run's record. A `.dev` trial (`bazel run //flash:cascabel_flash.dev`) passes
unfiltered.

## Each property and how it is guaranteed

**Proved** = an `ensures` (or ghost invariant) checked by the verified build. **Type** = the
compiler refuses the alternative (a `broken/` demo shows it). **Tested** = `flash_check`.
**Trusted** = rests on something this crate cannot prove.

| Property | How | Where |
|---|---|---|
| Round trip: `decode(encode(f))` gives `f` back (same expiry, same indices) | **Proved** | `codec::decode_payload` `round_trip` and `complete`; `codec::reopen` states the composition directly: `same` (any result equals `f`) and `always` (`Some` when `f`'s indices are in the catalogue) |
| Canonical: a payload that decodes is exactly the encoding of what it decodes to, so it never decodes to a *different* message | **Proved** | `decode_payload` `exact`: `result ≡ Some f → specs.encode f.expires f.keys ≡ bytes` |
| Decoding is total: any bytes give `Some` or `None`, never a panic, no out-of-bounds read, no overflow | **Proved** | `#[total]` plus the build's index and overflow goals, for `decode_payload`, `open`, `find_cookie`, `take` |
| Cookie round trip: `seal` always succeeds with canonical lowercase hex and `open` decodes the exact expires and keys; `seal -> hex_decode -> split_at -> decode_payload` always yields `Some` with exact payload when indices are in `catalogue` | **Proved** | `cookie::seal` (`always`, `exact_len`, `prefix`, `canonical`, `decodes`, `round_trip_payload`); `cookie::open` (`round_trip`); `cookie::seal_decode_round_trip` (`some`, `exact`). (See below for the remaining `HmacKey::verify` completeness gap in `cascabel_crypto`.) |
| What `open` returns is what the cookie's payload says, unexpired, from the catalogue | **Proved** | `open` `exact` (`take (2·|payload|) value ≡ hex (encode f)`), `fresh` (`now < f.expires`), `known` (every index `<` catalogue length), `round_trip`; `take` repeats `fresh` and `known` |
| A tampered or foreign cookie opens to nothing | **Trusted** (HMAC-SHA-256 unforgeability) and **tested**: every one-character change (1,290) and every truncation (86) of a sealed value, another key, upper-case hex, an appended byte | `flash_check` `cookie_checks`. Mutants removing the tag check, or the session from the MAC, were run by hand: 1,086 and 4 self-checks fail |
| Bound to the session: a flash sealed for one binding does not open under another | **Tested** (relies on HMAC and SHA-256) | `flash_check`: bob, anonymous, mallory replays |
| Size: payload ≤ 13 bytes, cookie value ≤ 90, `Set-Cookie` ≤ 156 | **Proved** (payload: `encode_payload` `size`; value: `seal` `size`, `exact_len`; header: `SetCookie`'s ghost `length bytes ≤ MAX_SET_COOKIE`) | a full flash's header is exactly 156 bytes (tested) |
| A flash holds at most 4 messages; expiry ≤ year 10000 | **Proved** (ghost invariant of `Flash`; `push`'s `full`, `added`, `kept`) | |
| Cookie attributes: every value starts `__Host-flash=` and ends `; Path=/; Secure; HttpOnly; SameSite=Lax`; the clearing value is exactly `__Host-flash=; Max-Age=0; Path=/; Secure; HttpOnly; SameSite=Lax`; `set_cookie` never equals `clear_text` | **Proved** (`set_cookie` `attributes`, `non_clear`, `clear_cookie`, `Taken::clearing`) and **type** (`SetCookie`'s field is private; no caller passes an attribute) | `broken/insecure_cookie.rs` |
| No header splitting: a `SetCookie` holds no control byte | **Proved** (`header_value_ok bytes ≡ true`, core's spec, derived directly from `cascabel_crypto`'s `hex_ok` postcondition on `hex_encode`) | |
| One-shot: reading yields an obligation that only a clearing or replacing `Set-Cookie` discharges | **Type** (linearity: `Taken` has no `Drop`) and **proved** (`clearing`: `sent` — a cookie that was sent is always cleared; `take`: `cleared` — a flash read implies a cookie was sent) | `broken/forget_to_clear.rs`, `broken/clear_twice.rs` |
| Messages cannot inject markup | **Proved in core** + **type**: `render` returns core's `Html`, whose ghost invariant `IsMarkup` core proves for every constructor; message text enters only by `Html::text` (core's `escape_text`, proved `text_safe`) and classes by `Attrs::set` (core's attribute escaping). This crate never calls `dangerous_raw_html` (its `requires { IsMarkup }` would be a goal here) | tested: `<b>`, `&`, `"` in a text render escaped |
| No request data in a flash | **Type**: a message is a `MessageKey` (private index, made only by `Catalogue::key`) | `broken/text_message.rs`, `broken/forge_key.rs` |
| Status and page cannot disagree | **Type** (`ErrorResponse` has no status field) and **proved** (`status()` `≡ specs.status self.kind`; `respond`/`respond_json` keep the kind; `InternalError::respond` gives `Internal`) | `broken/status_mismatch.rs` |
| Every kind has exactly one status and one page | **Proved** (`status_of` `≡ specs.status`, total; `kind_of_status` `inverse` and `complete`, so the table is a bijection on the eight statuses) and **type** (`page` is a `match` over named fields the compiler checks to be exhaustive) | |
| The 500 page can never include internal detail | **Type**: pages are chosen by a fieldless `ErrorKind`; `InternalError` is not convertible to one | `broken/detail_in_page.rs`; tested: the detail is absent from the body |
| Catalogue checks (names, duplicates, texts, 1–256 entries) | **Proved** (ghost `0 < length entries ≤ 256`; `key`'s index is in range; `is_message_name`'s length bound) and **tested** (every refusal) | |
| `describe()` table and JSON | **Tested** (and proved total, no panics) | |

## Planted bugs: the verified build refused all 23

`planted.json`, run by `flash/check-with-rattle.sh`: a wrong version check, a wrong
expiry weight in decode, a duplicated byte in encode, an off-by-one index bound, five messages,
a missing expiry bound, a fifth `push`, opening at the expiry second, checking against a larger
catalogue, `Secure` dropped from the attributes, a clearing cookie with `Max-Age=60`, the
`__Host-` prefix dropped, the tag omitted in `seal`, `clearing` forgetting a sent cookie, `take`
reporting no cookie, 404 sent as 400, 403 read back as 404, `respond` answering with the wrong
kind, an internal error answered as 503, a JSON response marked HTML, `key` returning the next
index, a 257-entry catalogue, an empty message name.

## What is not proved (open, honest)

- **HMAC and SHA-256 verification completeness:** Wave 8C strengthened `cascabel_crypto` with
  `HmacKey::sign` `length result.bytes ≡ 32`, `Tag::to_hex` `length` + `hex_ok`, and
  `hex_decode` `round_trip`, which closed `seal` non-failure, `set_cookie` non-clearing / header
  cleanliness without runtime fallbacks, `open::round_trip`, and `seal_decode_round_trip` (0
  axioms, 0 holes). However, `cascabel_crypto`'s `HmacKey::verify` contract still specifies only
  `result ≡ true → length tag.now ≡ 32`, with no completeness `verify(m, sign(m).as_bytes()) ≡ true`
  postcondition and no functional spec for HMAC-SHA-256. Therefore `open(seal(flash)) == Some(flash)`
  through the `HmacKey::verify` check itself remains **tested + trusted** rather than proved in
  `cascabel_flash`.
- `ErrorPages::respond` and `InternalError::respond` are not `#[total]`: core's `Html::as_bytes`
  is not marked `#[total]`. They have no loop and every other goal is proved.
- Rendering's escaping is core's proof, stated here by type, not restated as an `ensures` (an
  `Html`'s bytes are private to core).
- Constant time: the tag check is crypto's `ct_eq` (argued there by construction, not proved).
- Router wiring (`Cx::flash_next`, `Cx::flash_html`, and response `CookieSlot::Flash`) is tested
  in `server/` (`server_check --self-check`) and `flash/tests/router_check.rs`.
