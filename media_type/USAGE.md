# `shed_media_type`

A bounded, pure HTTP media type and `Accept` selector (RFC 9110 §§ 8.3, 12.4.2, 12.5.1) in
plain Rattle. It depends only on Rattle `std` — no web framework dependency and no host I/O.

## Documented Subset and Design Rules

1. **Concrete `MediaType` (RFC 9110 § 8.3.1):**
   - `type/subtype` of lowercase ASCII `tchar` tokens, each `1..=127` bytes (RFC 6838 § 4.2).
   - No whitespace around `/`, no parameters, and no `*` wildcards (`Error::WildcardNotAllowed`).
2. **Request `ContentType` (RFC 9110 § 8.3) — distinct from response `Accept`:**
   - Parses a concrete `MediaType` plus a documented parameter subset: `charset` and `boundary`
     (token or RFC 9110 § 5.6.4 quoted-string, decoded length `1..=256`, at most once each).
   - `charset` comparisons are ASCII case-insensitive (`has_charset_ignore_case`); `boundary`
     preserves case and bytes as parsed (it does **not** enforce RFC 2046 § 5.1.1 delimiter
     validity; see item 4).
   - Any other parameter (for example `version=2`, `profile=...`, or `q=...`) is explicitly
     rejected with `Error::UnsupportedParameter` rather than silently discarded.
   - Duplicates return `Error::DuplicateParameter`; malformed syntax returns
     `Error::MalformedParameter`; wildcards return `Error::WildcardNotAllowed`.
3. **Response `Accept` (RFC 9110 §§ 12.4.2, 12.5.1):**
   - Parses up to `MAX_RANGES` (64) comma-separated media ranges (`*/*`, `type/*`,
     `type/subtype`) within `MAX_HEADER_BYTES` (4096). `*/subtype` is rejected as
     `Error::MalformedMediaRange`.
   - Empty comma-separated elements are ignored per RFC 9110 § 5.6.1.2.
   - Only the case-insensitive `q` quality parameter (`0..=1000` thousandths; `0`, `0.ddd`,
     `1`, `1.000`, default `1000`) is supported. Non-`q` media-type parameters and RFC 9110
     § 12.5.1 `accept-ext` parameters (both `name=value` and bare tokens such as `; ext`) return
     `Error::UnsupportedParameter`; bare `; q` without `=` returns `Error::MalformedParameter`;
     duplicate `q` returns `Error::DuplicateParameter`; invalid `q` returns `Error::InvalidQuality`.
   - Comma splitting respects RFC 9110 § 5.6.4 quoted strings and `\` escapes (e.g.
     `text/html; foo="a,b", application/json` returns `Error::UnsupportedParameter`, and
     unterminated quotes return `Error::MalformedParameter`).
4. **Strict-subset choices (intentional rejections and bounds):**
   - Trailing bare `;` (e.g. `application/json;` or `text/html;`) is rejected as
     `Error::MalformedParameter`.
   - Empty quoted-string parameter values (`""`) are rejected as `Error::MalformedParameter`.
   - ASCII-safe `qdtext` excludes `obs-text >= 0x80` (both `qdtext` and `quoted-pair` reject
     control bytes such as `\r`, `\x00`, `\x0b`, `\x0c`, `\x7f`, and bytes `>= 0x80`).
   - Type, subtype, and parameter name tokens follow RFC 9110 § 5.6.2 `tchar` plus the
     RFC 6838 § 4.2 127-byte length cap: `*` is allowed inside non-wildcard tokens such as
     `a*b` or `text/*foo`, while bare `*` is rejected for concrete `MediaType` and `ContentType`
     (`Error::WildcardNotAllowed`) and `*/subtype` is rejected in `Accept`
     (`Error::MalformedMediaRange`).
   - **Generic parameter bound vs. RFC 2046 § 5.1.1 multipart delimiter:** `Content-Type`
     `boundary` decoded values are accepted up to `MAX_PARAM_VALUE_BYTES` (256 bytes) using
     generic HTTP parameter syntax (token or ASCII-safe quoted-string). This is only a generic
     HTTP decoded parameter-value bound and does **not** validate a multipart delimiter.
     RFC 2046 § 5.1.1 requires a multipart boundary of 1–70 characters from a restricted
     alphabet (`bcharsnospace`/`bchars`) with no final space. The generic parser is kept
     separate from multipart semantics: it accepts a 70-byte boundary, a 71-byte boundary, and
     a quoted trailing-space boundary such as `multipart/form-data; boundary="abc "` (with the
     trailing space preserved in `ct.boundary()`). Multipart consumers must validate
     RFC 2046 § 5.1.1 length, alphabet, and no-final-space rules themselves (demonstrated in
     `tests/self_check.rs` and `scripts/oracle.py`).
5. **Absent vs empty vs unacceptable:**
   - `select_header(None, offers)` (absent `Accept`): RFC 9110 § 12.5.1 implies no preference —
     selects `offers[0]` with `q=1000` (or `Selection::NoOffers` when `offers` is empty).
   - `select_header(Some(b""), offers)` (present empty `Accept`, 0 ranges): returns
     `Selection::NotAcceptable` for non-empty offers (or `Selection::NoOffers` when `offers` is
     empty). Malformed headers always return `Err(...)` even if `offers` is empty.
6. **Precedence, `q=0` exclusion and deterministic ties:**
   - For each offered `MediaType`, the most specific matching ranges win
     (`Exact` > `TypeWildcard` > `Any`).
   - If *any* matching range at that winning specificity has `q=0`, the offer's effective quality
     is `0` (excluded). In particular, `application/json;q=0` beats `*/*;q=1` in either order,
     and duplicate `application/json;q=0, application/json;q=1` remains excluded.
   - Otherwise, the maximum `q` at that winning specificity applies.
   - Eligible offers (`effective_quality > 0`) are ranked lexicographically by:
     `(effective_quality DESC, matched_specificity DESC, offer_index ASC)`.
   - Excluded representations (`effective_quality == 0`) are never selected.

## Design Comparison: Django and Phoenix

Compared against Django (`django/http/request.py`: `accepted_types`, `get_preferred_type`,
`MediaType`) and Phoenix (`lib/phoenix/controller.ex`: `accepts`):

| Aspect | Django | Phoenix | `shed_media_type` |
|---|---|---|---|
| `application/json;q=0, */*;q=1` | Drops `q=0` in `accepted_types` before matching, so `*/*;q=1` can still match `application/json`. | Short-circuits `*/*` when `"html"` is offered; does not enforce `q=0` precedence over wildcards. | Keeps `q=0` ranges; most specific matching range wins, so `q=0` excludes the offer (proved in `proofs/Lib.antt`). |
| Quality representation | `float` rounded to 3 decimals; invalid `q` silently defaults to `1`. | `Float.parse`; invalid `q` silently defaults to `1.0`. | Exact `u16` thousandths (`0..=1000`); invalid `q` returns `Err(Error::InvalidQuality)`. |
| Malformed ranges / unsupported params | Silently skipped or matched loosely. | Silently skipped; ties sort by raw header text. | Explicit `Error` variants; unsupported params return `Err(Error::UnsupportedParameter)`. |
| Bounds | Unbounded header & range count. | Unbounded header & range count. | `MAX_HEADER_BYTES = 4096`, `MAX_RANGES = 64`, `MAX_OFFERS = 64`, `MAX_TOKEN_BYTES = 127`, `MAX_PARAM_VALUE_BYTES = 256`. |

## Future Router Integration Notes (Not Wired in This Pilot)

In `server/src/router.rs:567–605`, `content_type_essence`, `header_has_media_type`,
`wants_json`, and `wants_binary_proc` currently strip parameters without validation (so
`Accept: application/json;q=0` is treated as wanting JSON). When integrated later:

- Keep route-level policy in the router: `/_cascabel/rpc/` paths still force JSON/binary RPC
  error formatting regardless of `Accept`, and form endpoints still enforce
  `application/x-www-form-urlencoded` / `multipart/form-data` using `ContentType::parse`.
- Replace `header_has_media_type` for HTML-vs-JSON error negotiation with
  `select_header(accept, &[text_html, application_json])`, and for binary RPC preference put
  `application/json` at index 0 (`select_header(accept, &[application_json,
  application_vnd_cascabel_record])`) so an absent `Accept` header preserves
  `wants_binary_proc == false` (JSON default), or check `accept.is_none()` explicitly. Decide
  explicitly at the router layer how to handle `Err(...)` on malformed client headers.

## Direct Usage Snippet

```rust
use shed_media_type::{select_header, Choice, ContentType, MediaType, Selection};

let ct = ContentType::parse(b"application/json; charset=utf-8")?;
assert!(ct.is_essence(b"application", b"json") && ct.has_charset_ignore_case(b"utf-8"));

let json = MediaType::parse(b"application/json")?;
let bin = MediaType::parse(b"application/vnd.cascabel.record")?;
match select_header(accept_header, &[json, bin])? {
    Selection::Selected(Choice { index: 1, quality }) => { /* serve binary at quality */ }
    Selection::Selected(Choice { index: 0, quality }) => { /* serve JSON at quality */ }
    Selection::NotAcceptable => { /* 406 Not Acceptable */ }
    Selection::NoOffers => { /* unreachable for non-empty offers */ }
}
```

## Runnable Example

Build and run the full check script (builds and runs `media_type_example` as well as
`media_type_check`, the Python oracle, and the verified build):

```sh
CASCABEL_AGENT_OUT="$CASCABEL_SCRATCH/agent" media_type/check-with-rattle.sh
```

Or run the compiled example directly after building:

```sh
"$CASCABEL_SCRATCH/agent/media_type_example"
```
