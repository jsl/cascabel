# cascabel_oauth: proof status

Measured 2026-12-19 on branch `lane/oauth-client` with `$RATTLE_CHECKOUT/build/rattle`
and Bazel 9.3.1 (`.bazelrc.user`: `common --override_module=rattle=$RATTLE_CHECKOUT`).
Labels: **enforced by types** (the compiler refuses the alternative), **proved** (a verified
build that passed, run here), **tested** (`oauth_check`), **trusted** (outside this crate).

## Commands and results

| Command | Result |
|---|---|
| `bazel build //oauth:cascabel_oauth` | exit 0: contracts, theorem and typing; `tools/agent/check` reads **proved, 153 of 153 goals, no axioms, no unproved modules** |
| `bazel build //oauth/shell:cascabel_oauth_shell` | exit 0 (Rust dialect, no contracts of its own: built, not proved) |
| `tools/agent/check oauth --planted --write-status` | PASSED: build, selfcheck (348 checks, 0 failed), broken 7 of 7 refused, verify 1 of 1 proved, planted 6 of 6 refused |
| `oauth_check` (the self-check binary) | `oauth self-check: 348 checks, 0 failed`, 47 of them `live ok` against the loopback fake provider |
| `oauth_example` | prints the review table, a 303 and the flow cookie, `answer 400 (oauth.callback.unknown_state)`, `example: ok` |

`status.json` is written by the planted run from the same report.

## Proved (verified build, `cascabel_oauth`)

- Byte classes: `all_vschar`, `all_scope_bytes`, `all_scope_text`, `is_name`, `is_setting`,
  `all_unreserved` agree with `specs/Lib.antt` (loop invariants in `proofs/Invariants.antt`).
- `is_random_text` ≡ `specs.random_text` (43 base64url bytes); `State`, `Verifier`, `Nonce`,
  `FlowCookie` carry it as an invariant; `FlowCookie::from_header` returns only such values.
- `FlowCookie::set_cookie` returns a valid header value (`header_value_ok`).
- `FlowTable::take`: `single_use` (no flow with that state is left, `specs.none_has`) and `found`
  (the flow handed back has that state), whatever the table held, duplicates included.
- `FlowTable` stays within `MAX_PENDING` (1024); `purge` and `evict_soonest` never grow it;
  `count` stays within `MAX_PENDING`. (Which flow is evicted, and the anonymous / signed-in /
  per-session shares, are tested, not proved: see below.)
- `check_flow`: `Ok` only when the flow's provider, binding digest match and `now < expires`.
- `is_expired` ≡ `expires_at ≤ now`; `needs_refresh` ≡ `expires_at ≤ now + 60`; `expiry` sums
  without overflow under its bounds.
- `TokenSet` invariants: access token non-empty, at most 4096 visible ASCII bytes; refresh token
  and scope bounded and well formed; ID token ≤ 8192 bytes; `expires_at` ≤ `MAX_TIME + MAX_EXPIRES_IN`.
- `AuthorizeUrl` and `Code`, `ClientId`, `ClientSecret`, `IdClaims` carry their byte-class and
  length invariants; a `Provider` keeps its flow lifetime in 30..3600 s and at most 16 scopes.
- `OAuthError::status` is within 400..503; `ProviderUrl` paths satisfy fetch's `all_prefix`;
  `OAuthDecl` stays within `MAX_PROVIDERS` and `find` returns an index in range.
- Every index, slice and arithmetic operation in the crate (no overflow, no out-of-bounds).

Planted bugs (`planted.json`), each refused by the verified build at the named goal: `take`
removing only the first match (`flows-preserved`), `check_flow` skipping the binding or
accepting the expiry second (`returns-clause-ok`), `needs_refresh` and `is_expired` off by one
(`returns`), `is_random_text` accepting 42 bytes (`returns`).

## Enforced by types (`broken/`, each refused by the compiler)

A state chosen by the caller, a cloned PKCE verifier, a printed client secret, a made-up
`TokenSet`, a method on `SealedTokens` that reads the token, a forged `ProviderId`. `Verifier`
is moved into the flow table and out of it into the token request: it is used once.

What these demos do **not** show (corrected after review):

- `broken/log_token.rs` is refused by a borrow-lifetime error (a `String` borrowed for a
  `&'static str` field), not by a type that excludes tokens: a leaked `&'static str` holding a
  token would compile. That the shell's events carry no token is a convention of the shell,
  tested by `oauth_check` (it searches the log for the token, code, secret and cookie).
- "The app never handles the token" is a convention of the shell's API, not enforced:
  `decode_tokens`, `encode_tokens`, `parse_token_response` and `TokenSet::bearer` are public in
  `cascabel_oauth` (the shell is a separate crate), the app holds the at-rest key, and the
  sealing context is the fixed `cascabel-oauth-tokens/1:<provider name>`, so app code can open
  `SealedTokens` and read the bearer value.
- A real `ProviderId` from another declaration compiles; `OAuthDecl::provider` refuses it at
  run time unless the provider at its position has the same name (an FNV-1a tag of the name;
  tested).

## Tested only (`oauth_check`, not proved)

- Callback parsing (`parse_callback`: duplicates, unknown parameters, percent-encoding, size).
- Token response parsing (`parse_token_response`): JSON limits and duplicate keys (json crate),
  `token_type` Bearer only, `expires_in` 1..1 year, 400/401 error mapping, a 200 carrying
  `error`, oversized and malformed bodies. Its contracts prove only the bounds of what it
  returns (lint: "bounds-only ensures"), not that it read the right member.
- The authorize URL's exact query; the token request bodies; Basic authorization encoding.
- ID token claims (`iss`, `aud`, `exp`, `nonce`, `sub`, `email_verified`). A reviewer's
  mutants confirmed that the verified build still passes with the nonce check removed from
  `check_id_token`, or with `token_type` Bearer no longer required by `parse_token_response`:
  these two security checks rest on `oauth_check` alone.
- The flow table's shares (regression for the exhaustion finding): anonymous flows at most
  `MAX_ANONYMOUS_PENDING` (512), a new one evicting the anonymous flow that expires soonest and
  never refused; signed-in flows at most `MAX_SIGNED_IN_PENDING` (512), `MAX_PENDING_PER_OWNER`
  (8) per session, a session's ninth evicting its own soonest; a new session past 512 refused;
  through the shell, 1024 anonymous `begin`s leave signed-in and new anonymous `begin`s working.
- `OAuthDecl::provider` refusing an in-range handle of another declaration's provider.
- RFC 9207: a callback `iss` naming another issuer refused; with `requires_iss`, a callback
  without `iss` refused too.
- `parse_token_response` reads only `application/json` (any case, optional parameters), not
  `application/jsonp` or `application/json-seq`.
- `describe_markdown` escapes `|`, `` ` `` and `\` in declared values (a hostile scope,
  client id and issuer stay in their cells).
- The whole shell: settings loading, `begin`/`finish`/`refresh`/`fresh`/`authorize`, sealing
  (XChaCha20-Poly1305 under a per-provider context), the log, `describe_markdown`/`json`.
- Against the loopback fake provider: success, wrong state, replayed state, wrong browser and
  session, wrong provider, PKCE mismatch, access denied, error responses, oversized, malformed
  and HTML token responses, 503, wrong nonce, wrong issuer, expired flow, expiry and refresh.

## Trusted

The Rattle compiler and checker; `cascabel_crypto` (SHA-256, base64url, XChaCha20-Poly1305,
the OS random source: tested there against published vectors); `cascabel_json`;
`cascabel_fetch` and its shell (sockets, TLS when the endpoint is `https`).

## Not done / open

- The ID token's JWS signature is not verified (OIDC Core §3.1.3.7(6) permits this only for a
  token received directly from the token endpoint over verified TLS). JWKS is not implemented.
- `parse_token_response`, `parse_callback`, `authorize_url`, `check_id_token` have bounds-only
  or shape contracts; their functional behaviour is tested, not proved.
- Pending flows are in process memory: one process (or sticky routing) only.
- Residual denial of service: anonymous `begin`s faster than 512 per flow round trip evict
  other visitors' sign-in flows, and many signed-in sessions can fill the signed-in share; apps
  must rate-limit the connect route (USAGE.md, "The handlers an app registers").
- No `CONTRACTS.lock` yet: a person approves the contracts, then `tools/contracts/lock.py oauth`.
