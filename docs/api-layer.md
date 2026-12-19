# Public JSON API Layer: CORS, Bearer Tokens & OpenAPI 3.1

Cascabel's public JSON API layer provides declarative, fail-closed CORS policy evaluation,
scoped Bearer API token parsing and verification, and single-source OpenAPI 3.1.0 JSON
derivation.

- Pure plain-Rattle crate: [`api/`](../api/src/lib.rt) (`//api:cascabel_api`, proved with 0
  axioms and 0 unproved modules; see [api/PROOF-STATUS.md](../api/PROOF-STATUS.md)).
- Rust-dialect HTTP adapter shell: [`api/shell/`](../api/shell/src/lib.rs)
  (`//api/shell:cascabel_api_shell`, proved memory/type-safe with 0 axioms).
- Quickstart & runnable example: [api/USAGE.md](../api/USAGE.md).

---

## 1. CORS Declarations (`CorsPolicy`, `CorsDecision`, `eval_cors`)

Declare CORS policies once at startup with `CorsPolicy::build`:

```rust
let policy = CorsPolicy::build(
    &[b"https://app.example.com".to_vec()], // explicit allowed origins
    false,                                  // allow_any_origin
    &[b"GET".to_vec(), b"POST".to_vec()],   // allowed_methods
    &[b"Authorization".to_vec(), b"Content-Type".to_vec()],
    &[b"X-Request-Id".to_vec()],            // exposed_headers
    true,                                   // allow_credentials
    600,                                    // max_age_secs
)?;
```

### Guarantees

- **Startup invariant (proved, `CorsPolicy::build`):**
  - `allow_credentials && allow_any_origin` is ALWAYS refused with
    `Err(ApiError::WildcardWithCredentials)` and enforced by a ghost invariant on `CorsPolicy`.
  - Every entry in `allowed_origins` must be a valid `http://` or `https://` origin
    (`<= 255` bytes) with a non-empty authority and no CR, LF, whitespace, control bytes,
    trailing path (`/`), query (`?`), fragment (`#`), userinfo (`@`), backslash (`\`), or
    wildcard (`*`).
  - Every method in `allowed_methods` must be `1..=64` ASCII uppercase letters (`A-Z`);
    every header in `allowed_headers` and `exposed_headers` must be `1..=64` bytes of
    `[A-Za-z0-9-_]`.
- **Non-reflection & Vary (proved, `eval_cors`):**
  - `eval_cors` NEVER emits `Access-Control-Allow-Origin: <origin>` (`AllowOrigin::Exact(orig)`)
    unless `origin_opt == Some(orig)` AND `orig` is listed in `policy.allowed_origins`.
  - `AllowOrigin::Any` (`*`) is emitted ONLY when `allow_any_origin && !allow_credentials`.
  - When `allow_credentials == true`, `eval_cors` NEVER emits `*` and ALWAYS sets
    `vary_origin == true` (`Vary: Origin`).
  - Preflights (`OPTIONS` + `Access-Control-Request-Method`) with a missing or untrusted
    `Origin`, an undeclared method, or an undeclared header in `Access-Control-Request-Headers`
    ALWAYS return `CorsDecision::PreflightDenied`.
- **HTTP shell (`api/shell/`, tested):**
  - `handle_preflight(&policy, &req) -> Option<Response>` returns `None` for non-preflight
    requests, `204 No Content` with CORS headers for `PreflightAllowed`, and `403 Forbidden`
    (with `Vary: Origin` when credentials or an allowlist are active, and no
    `Access-Control-Allow-Origin`) for `PreflightDenied` or duplicate `Origin`/`Access-Control-Request-Method`
    headers.
  - `apply_cors(&policy, &req, resp) -> Response` attaches CORS headers for `Allow` and still
    adds `Vary: Origin` on `NoCors` when required; duplicate `Origin` headers fail closed.

---

## 2. Scoped Bearer API Tokens (`csk_<env>_<prefix>_<secret>`)

API tokens follow a fixed structured format:

```
Bearer csk_<env>_<prefix>_<hex_secret>
```

- `env`: `2..=16` bytes of `[a-z0-9]` (e.g., `live`, `test`).
- `prefix`: `4..=16` bytes of `[a-z0-9]` (public lookup key stored alongside the hash).
- `secret`: `32..=128` bytes of lowercase hex `[0-9a-f]`.

### Guarantees

- **Total non-panicking parser (proved, `parse_bearer`):**
  - Bounded at `MAX_BEARER_HEADER_BYTES = 256`; returns `TokenError::MissingHeader`,
    `TokenError::NotBearer`, or `TokenError::MalformedToken` without allocating or panicking
    on hostile input.
  - `TokenError` is a unit enum carrying no token bytes, so errors can never leak secrets.
  - `ParsedBearer` keeps `secret` private (tested via `api/broken/read_bearer_secret.rs`).
- **Authorization & liveness (proved, `verify_token` & `verify_token_against_digest`):**
  - Uses `cascabel_crypto::sha256` and `cascabel_crypto::ct_eq` to compare `sha256(secret)`
    against `record.secret_hash` (32 bytes).
  - Returns `Ok(ApiPrincipal)` **only when ALL of the following hold**:
    1. `record.revoked == false`
    2. `now_ms < record.expires_at_ms` (strict expiry: `now_ms == expires_at_ms` is refused)
    3. `(record.scopes & required_scopes) == required_scopes`
    4. `parsed.env == record.env`, `parsed.prefix == record.prefix`, `record.secret_hash.len() == 32`, and `ct_eq(computed_digest, record.secret_hash) == true`
- **Private credential type (types):**
  - `ApiPrincipal` has private fields (`tenant_id`, `token_id`, `granted_scopes`,
    `required_scopes`) and can only be constructed inside `api::token`. Callers cannot forge
    one or escalate `granted_scopes` (`api/broken/forge_principal.rs`,
    `api/broken/mutate_principal_scopes.rs`).
- **HTTP shell (`api/shell/`, tested):**
  - `authenticate_bearer(&req, &store, now_ms, required_scopes) -> Result<ApiPrincipal, Response>`
    reads `Authorization` (failing closed on duplicate headers), looks up `TokenRecord` by
    `(env, prefix)` via `TokenStore`, and returns:
    - `401 Unauthorized` with `WWW-Authenticate: Bearer`, `Cache-Control: no-store`, and a
      static JSON error body on missing/malformed/unknown/wrong-secret/revoked/expired tokens.
    - `403 Forbidden` with `WWW-Authenticate: Bearer error="insufficient_scope"` and
      `Cache-Control: no-store` on `TokenError::InsufficientScope`.

---

## 3. Declarative API & OpenAPI 3.1.0 (`ApiDecl`, `render_openapi`)

Applications declare their JSON API once as an `ApiDecl` value (`title`, `version`, and
`Vec<EndpointDecl>` with `HttpMethod`, `path`, `summary`, `operation_id`, `required_scopes`,
and typed `request_fields` / `response_fields: Vec<FieldDecl>`).

- **Validation (proved, `ApiDecl::validate`):**
  - Refuses empty `title` (`EmptyTitle`), empty `version` (`EmptyVersion`), and control bytes
    (`InvalidText`).
  - Refuses paths not starting with `/`, paths with control bytes/whitespace/`?`/`#`/`\`
    (`InvalidPath`), duplicate field names within a schema (`DuplicateField`), and duplicate
    `(method, path)` pairs (`DuplicateEndpoint`).
- **Deterministic JSON-safe rendering (proved total, tested with `cascabel_json::decode`):**
  - `render_openapi(&decl) -> Vec<u8>` emits OpenAPI `3.1.0` JSON using
    `cascabel_core::push_json_string` for every dynamic string (zero raw string interpolation).
  - Endpoints sharing the same `path` (e.g., `GET /v1/items` and `POST /v1/items`) are grouped
    under one path object so `"paths"` has unique JSON keys (verified against
    `cascabel_json::decode` with `DuplicateKeys::Reject`).
  - `openapi_response(&decl) -> Response` serves the rendered document with `Content-Type: application/json`.

---

## 4. Verification

```sh
# Verified Bazel proof build (0 axioms, 0 unproved modules)
LOGS=$CASCABEL_SCRATCH/api-layer/verify VERIFY_STRICT=1 \
  ./verify.sh //api:cascabel_api //api/shell:cascabel_api_shell

# Unproved self-checks, OpenAPI JSON decode check, example, USAGE parity, and broken demos
OUT=$CASCABEL_SCRATCH/api-layer/check ./api/check-with-rattle.sh

# Contract lock & planted-bug audit
python3 -B tools/contracts/lock.py api --check
CASCABEL_AGENT_OUT=$CASCABEL_SCRATCH/api-layer/agent \
  ./tools/agent/check api --planted --write-status --md
```
