# Shared token buckets for a trusted Redis sidecar

Build the optional Rattle crate with the existing ratelimit library.
Run bash ratelimit/redis/check-with-rattle.sh with RATTLE, RATTLE_CHECKOUT,
disk-backed CASCABEL_SCRATCH and the pinned Redis image cached locally.

Use RedisBuckets::loopback(namespace, port, timeout) on a worker. Supply a
nonempty ASCII namespace up to 96 bytes and a positive timeout up to 30s.
Call spend with 1–32 distinct Bucket::new(id, burst, refill_ms) values.
The application derives the 32-byte IDs and owns policy and key rotation.
Use a dedicated namespace. Each hash uses namespace plus a colon and the
lowercase hex ID. Fields are capacity, refill_ms, tokens and last_ms.

One synchronous TCP connection and one fixed EVAL per decision use Redis
TIME and fractional refill. A missing key starts full. A successful debit
sets expiry to twice the full refill time with a minimum of one second.
Exhausted leaves all balances unchanged. Configuration errors, incompatible
state and transport failures must fail closed. A lost reply may follow a
debit. Never automatically retry. Redis isolates the script from other
commands but cannot roll back arbitrary errors during the write phase.

Use only in an isolated namespace with a trusted loopback Redis process.
No authentication, TLS, cluster support, persistence or eviction guarantees.
Keep this blocking call off the reactor. Measure load before adoption.

## Temporary records and markers

RedisRecords::loopback and RedisMarkers::loopback take the same endpoint
arguments as RedisBuckets. Each data type and application purpose requires
a separate, caller-owned namespace. Keys use the same opaque 32-byte ID
format. Callers own ID generation, verification and lifecycle policy.

RedisRecords::reserve(id, bytes, seconds) stores 1–4096 bytes for 1–86400
seconds with SET EX NX. A collision returns false without replacing the
existing value. RedisRecords::take(id) uses GETDEL (Redis 6.2 or newer)
and returns None for missing or expired values. It bounds the reply before
allocating. Use trusted writers with matching bounds. A malformed or
oversized existing value may be deleted before rejection.

RedisMarkers::mark(id, seconds) sets or renews a marker with a positive
u32 TTL. RedisMarkers::contains(id) checks existence. A missing record
cannot distinguish expiration from eviction, restart or failover data loss.
Review durability and access controls before relying on these operations.
There is no distributed exactly-once guarantee. Each call uses a single
connection and deadline. A lost reply may follow a committed mutation.
The implementation exposes no arbitrary command or script interface.

## Concurrent capacity leases

Use RedisLeases::loopback(namespace, port, timeout, duration_ms) with a
dedicated namespace and a duration of 1000 through 86400000 milliseconds.
Each call takes a fresh connection identifier of 1–256 bytes, stable for
that connection's lifetime, and 1–32 distinct LeaseScope values with positive
limits. All writers must agree on scope IDs, limits and duration. Never reuse
an ID across connections. Each scope stores a sorted set of opaque members
scored by expiration in milliseconds according to Redis TIME.

join returns true only if all scopes have capacity and the ID is absent or
expired in each one. renew returns false when any scope has expired or lost
the member. Stop serving the connection on a failed renewal. leave removes
the ID from the requested scopes and is idempotent. Send cleanup through a
bounded worker queue and rely on expiry if cleanup cannot run. Never run
these synchronous calls on the reactor or in its destructors.

A fixed script checks all scopes before granting any. The same single-primary
and ambiguous-outcome restrictions as spend apply. The script prunes expired
entries during successful grants and renewals. Limit cardinality and measure
pruning time under expected load. The lease is a capacity check, not an
authorization decision or fencing token for persistent writes.

## Static scripts

RedisScript::loopback(source, port, timeout) takes a trusted static Lua
program of 1–16384 bytes. Pass runtime data separately to run(keys, args).
Use 1–32 nonempty keys of up to 256 bytes and up to 64 binary arguments
of up to 4096 bytes each. The encoded request is limited to 65536 bytes.
This adapter sends EVAL to a trusted loopback primary. Applications must
scope their own keys, limit script execution cost and validate the result.
The network timeout cannot cancel a script already running on the server.

Return a flat array of at most 256 bulk strings with at most 4096 bytes
each and a combined payload of at most 65536 bytes. Empty strings and an
empty array are valid. Integer, null, nested and malformed replies fail
closed. No script cache, retries, rollback or cluster support are provided.
The static lifetime does not enforce script safety. Review programs like
other trusted application code and never construct them from request data.

For repeated operations on one dedicated worker, create a mutable
ScriptChannel with script.channel(). It opens lazily on the first run
and reuses a single socket for the same script. Each request gets its
own timeout. A malformed or lost reply retires the socket immediately.
Only the next explicit call opens another.

Before a kept socket is used again, run checks without waiting that it is
still open and has nothing to read. If not, it drops the socket before
sending and opens a new one for the same call, within the same timeout.
Nothing is sent twice. Two things remain. Bytes that arrive after the check
cannot be detected and would be read as this call's reply, so the server must
send exactly one reply per request. A socket that closes after the check
fails the call with an ambiguous outcome. Choose this mode when the
application can tolerate that. Keep the default one-shot script.run for
infrequent operations.
