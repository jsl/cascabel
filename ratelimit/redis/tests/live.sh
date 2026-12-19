#!/bin/sh
# Run only inside the disposable, network-isolated test container.
set -eu
redis-server --bind 127.0.0.1 --save '' --appendonly no --daemonize yes
trap 'redis-cli shutdown nosave >/dev/null' EXIT
n=0
until [ "$(redis-cli ping 2>/dev/null)" = PONG ]; do
    n=$((n + 1))
    [ "$n" -lt 100 ]
    sleep 0.02
done
key() {
    printf 'test:budget:'
    i=0
    while [ "$i" -lt 32 ]; do printf '%02x' "$1"; i=$((i + 1)); done
}
redis-cli HSET "$(key 4)" capacity 1 refill_ms 60000 tokens 0 last_ms 1 >/dev/null
redis-cli HSET "$(key 5)" capacity 1 refill_ms 60000 tokens broken last_ms 1 >/dev/null
redis-cli SET "$(key 6)" wrongtype >/dev/null
redis-cli HSET "$(key 7)" capacity 1 refill_ms 60000 tokens 0 last_ms 8000000000000 >/dev/null
redis-cli HSET "$(key 12)" capacity 1 refill_ms 60000 tokens 1 >/dev/null
lease_key() { key "$1" | sed s/budget/lease/; }
redis-cli ZADD "$(lease_key 21)" 8000000000000 old >/dev/null
redis-cli ZADD "$(lease_key 22)" 1 old >/dev/null
redis-cli SET "$(lease_key 24)" wrongtype >/dev/null
/check --live
[ "$(redis-cli HGET "$(key 7)" last_ms)" = 8000000000000 ]
[ "$(redis-cli HGET "$(key 8)" tokens)" = 1 ]
[ "$(redis-cli HGET "$(key 9)" tokens)" = 1 ]
ttl=$(redis-cli PTTL "$(key 8)")
[ "$ttl" -gt 120000 ] && [ "$ttl" -le 240000 ] || exit 1
echo 'stored fields and expiry passed'
suffix=$(key 13)
suffix=$(printf '%s' "$suffix" | cut -d: -f3)
marker=$(redis-cli TTL "test:marks:$suffix")
record=$(redis-cli TTL "test:records:$suffix")
[ "$marker" -gt 240 ] && [ "$marker" -le 300 ] || exit 1
[ "$record" -gt 60 ] && [ "$record" -le 120 ] || exit 1
echo 'marker and record expiries passed'
[ "$(redis-cli ZSCORE "$(lease_key 21)" old)" = 8000000000000 ]
[ "$(redis-cli ZCARD "$(lease_key 22)")" = 1 ]
ttl=$(redis-cli PTTL "$(lease_key 20)")
[ "$ttl" -gt 60000 ] && [ "$ttl" -le 120000 ] || exit 1
echo 'renewal atomicity, pruning and lease expiry passed'
