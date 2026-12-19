# cascabel_deploy: proof status

`deploy/src/*.rt` is pure plain Rattle (`error.rt`, `proxy.rt`, `lifecycle.rt`,
`backup.rt`, `lib.rt` — each well under 1,000 lines). Every core pure operation is
`#[total]` with contracts against `deploy/specs/Lib.antt` and proofs in `deploy/proofs/`.
There are **0 axioms**, **0 postulates**, and **0 unproved modules** in both
`//deploy:cascabel_deploy` and `//deploy/shell:cascabel_deploy_shell`.

## Verified build

```
VERIFY_STRICT=1 ./verify.sh //deploy:cascabel_deploy //deploy/shell:cascabel_deploy_shell
```

Both crates report `proved`, `axioms = none`, `unproved_modules = none`.

## What is proved

| Module / Item | Proved guarantee |
|---|---|
| `Ipv4::from_octets`, `to_u32` | Packed big-endian `u32` representation; total, overflow-free. |
| `Cidr`, `Cidr::new`, `cidr_contains` | `prefix_len <= 32`, `mask == specs.cidr_mask prefix_len`, `cidr_contains == specs.cidr_matches`. |
| `parse_ipv4` | `#[total]`, no panics/out-of-bounds; `Some` implies `7 <= len <= 15` and strict IPv4 digits/dots only. |
| `is_https_proto` | `#[total]`, exact equivalence to `specs.is_https_proto` (`"https"`, case-insensitive ASCII). |
| `valid_forwarded_host` | `#[total]`, exact equivalence to `specs.valid_host_bytes` (`1..=255` bytes, no controls/CR/LF/whitespace/delimiters). |
| `TrustedProxies` (ghost) | `length blocks <= 64`; `is_trusted == specs.is_trusted`. |
| `ForwardedInfo` (ghost) | `!via_trusted_proxy => !is_https && forwarded_host == None`. |
| `resolve_forwarded` | `#[total]`; if `!is_trusted(peer_ip)`, ALWAYS `client_ip == peer_ip`, `is_https == false`, `forwarded_host == None`, `via_trusted_proxy == false`. When trusted: `via_trusted_proxy == true`, `is_https` and `forwarded_host` match specs, `xff_header == None => client_ip == peer_ip`. |
| `Lifecycle` (ghost) | `1 <= max_in_flight <= 1048576`, `in_flight <= max_in_flight`, `Stopped => in_flight == 0`, `Starting => in_flight == 0`. |
| `Lifecycle::mark_ready` | Monotone: `Draining` stays `Draining`, `Stopped` stays `Stopped`, `Starting -> Ready`. |
| `Lifecycle::begin_drain` | Never `Ready`; enters `Draining` with `sat_add64 now_ms grace_ms` (or preserves `Draining`/`Stopped`). |
| `Lifecycle::admit` | `Some` only when `Ready && in_flight < max_in_flight` (`in_flight + 1`); returns linear `InFlightToken`. |
| `Lifecycle::finish` | Consumes `InFlightToken`, decrements `in_flight` without underflow. |
| `Lifecycle::mark_stopped` | Enters `Stopped` iff `in_flight == 0`. |
| `Lifecycle::can_exit` | True iff `Stopped` or (`Draining` and (`in_flight == 0` or `now_ms >= deadline_ms`)). |
| `Lifecycle::livez_status` | `200` iff not `Stopped`, `503` iff `Stopped`. |
| `Lifecycle::readyz_status` | `200` iff `Ready && deps_healthy`, else `503`. |
| `BackupPolicy` (ghost) | `1 <= keep_count <= 4096`. |
| `is_sorted_asc` | Exact equivalence to `specs.sorted_asc`. |
| `select_expired_backups` | Rejects unsorted slices; returns `[]` when `len <= keep_count`; `len(out) <= len - keep_count`; **newest index `len - 1` is never in `out`**; exact match to `specs.expired_indices`. |

## Enforced by types (Rust/Rattle linearity & visibility)

Checked in `deploy/broken/*.rs`:
- `InFlightToken` has private fields and no `Drop`/`Clone`/`Copy`: cannot be forged (`forge_token.rs`), silently dropped (`drop_token.rs`), or double-finished (`double_finish.rs`).
- `Lifecycle` and `TrustedProxies` have private fields: cannot mutate `state` back to `Ready` (`mutate_lifecycle.rs`) or forge `TrustedProxies` from raw strings (`forge_trusted_proxies.rs`).

## Tested only (shell & boundaries)

- `cascabel_deploy_shell` (`deploy/shell/src/lib.rs`) is proved memory/type-safe by Rattle's Rust dialect with 0 axioms, and tested functionally by `deploy/shell/tests/shell_check.rs`: HTTP header extraction, JSON `/livez`/`/readyz` probes with `Cache-Control: no-store`, `DrainCoordinator` multi-thread & signal-flag tests, SQLite header verification, atomic `fsync` + `rename` backup & restore, WAL-active refusal, and retention pruning.
- `parse_ipv4` exact numerical octet decoding and `parse_xff_rtl` full right-to-left parsing are tested against valid/hostile vectors in `deploy/tests/self_check.rs`.

## Trusted

- The Rattle compiler, AnTT proof checker, and `@rattle//library/std`.
- The OS filesystem (`fsync`, atomic `rename`), `SystemTime`, and `AtomicBool` ordering.
