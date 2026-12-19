# cascabel_api: proof status

`api/src/*.rt` is pure plain Rattle (`error.rt`, `cors.rt`, `token.rt`, `openapi.rt`,
`lib.rt` — each well under 800 lines). Every core pure operation is `#[total]` with
contracts against `api/specs/Lib.antt` and proofs in `api/proofs/`. There are
**0 axioms**, **0 postulates**, and **0 unproved modules** in both
`//api:cascabel_api` and `//api/shell:cascabel_api_shell`.

## Verified build

```
VERIFY_STRICT=1 ./verify.sh //api:cascabel_api //api/shell:cascabel_api_shell
```

Both crates report `proved`, `axioms = none`, `unproved_modules = none`.

## What is proved

| Module / Item | Proved guarantee |
|---|---|
| `CorsPolicy` (ghost) | `!(allow_credentials && allow_any_origin)`, all origins pass `valid_origin_bytes`, all methods pass `valid_method_bytes`, all headers pass `valid_header_name_bytes`. |
| `CorsPolicy::build` | `#[total]`; refuses `allow_credentials && allow_any_origin` with `Err(ApiError::WildcardWithCredentials)`; preserves all policy fields and invariants. |
| `is_valid_origin` | `#[total]`; `Ok`/`true` implies `specs.valid_origin_bytes` (`http://` or `https://`, non-empty authority, `<= 255` bytes, no CR/LF/whitespace/control/`/`/`?`/`#`/`\`/`*`/`@`/`,`/`;`). |
| `is_valid_method`, `is_valid_header_name`, `parse_request_headers` | `#[total]`; exact equivalence to specs (`1..=64` bytes, valid charset); `parse_request_headers` outputs `1..=32` validated header names. |
| `eval_cors` | `#[total]`; non-reflection (`AllowOrigin::Exact(orig)` iff `origin_opt == Some(orig)` and `orig` is in `policy.allowed_origins`; `AllowOrigin::Any` iff `allow_any_origin && !allow_credentials`); `allow_credentials == true` always sets `vary_origin == true` and never `*`; preflights missing origin, with untrusted origin, undeclared method, or undeclared header return `CorsDecision::PreflightDenied`. |
| `ParsedBearer` (ghost) | `env` is `2..=16` `[a-z0-9]`, `prefix` is `4..=16` `[a-z0-9]`, `secret` is `32..=128` `[0-9a-f]`. |
| `parse_bearer` | `#[total]`; empty header gives `MissingHeader`; `Ok(p)` implies `<= 256` bytes, `Bearer ` prefix, and `csk_<env>_<prefix>_<secret>` exact split. |
| `ApiPrincipal` (ghost) | `(granted_scopes & required_scopes) == required_scopes`. |
| `verify_token_against_digest`, `verify_token` | `#[total]`; returns `Ok(ApiPrincipal)` ONLY when `!record.revoked`, `now_ms < record.expires_at_ms`, `(record.scopes & required_scopes) == required_scopes`, `env` & `prefix` match, `record.secret_hash.len() == 32`, and `ct_eq(computed_digest, record.secret_hash) == true` (where `verify_token` computes `computed_digest = cascabel_crypto::sha256(secret)`). |
| `ApiDecl::validate` | `#[total]`; `Ok(())` implies non-empty valid `title` & `version`, all endpoints valid (`valid_api_path`, valid text, `<= 64` fields, unique field names), and no duplicate `(method, path)` endpoints. |
| `render_openapi` | `#[total]` (never panics, overflows, or indexes out of bounds). |

## Enforced by types (Rust/Rattle visibility)

Checked in `api/broken/*.rs`:
- `ApiPrincipal` has private fields: cannot be forged (`forge_principal.rs`) or have `granted_scopes` mutated (`mutate_principal_scopes.rs`).
- `CorsPolicy` has private fields: cannot be forged with `allow_any_origin && allow_credentials` (`forge_cors_policy.rs`).
- `ParsedBearer` has private fields: cannot be forged (`forge_parsed_bearer.rs`) or have its `secret` read (`read_bearer_secret.rs`).

## Tested only (shell & boundaries)

- `cascabel_api_shell` (`api/shell/src/lib.rs`) is proved memory/type-safe by Rattle's Rust dialect with 0 axioms, and tested functionally by `api/shell/tests/shell_check.rs`: `apply_cors`, `handle_preflight` (`204`/`403`, duplicate `Origin` refusal), `MemoryTokenStore`, `authenticate_bearer` (`401` + `WWW-Authenticate: Bearer`, `403` insufficient scope, zero secret leakage), and `openapi_response` / `try_openapi_response`.
- `render_openapi` JSON structural validity (including `DuplicateKeys::Reject` parsing of grouped multi-method paths and escaped characters) is tested against `cascabel_json::decode` in `api/tests/self_check.rs`.

## Trusted

- The Rattle compiler, AnTT proof checker, `@rattle//library/std`, `//core:cascabel_core`, and `//crypto:cascabel_crypto`.
