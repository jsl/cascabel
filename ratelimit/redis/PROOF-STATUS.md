# Behavioral evidence only

The Redis adapter, Lua script and transport have no formal proof.
The standalone test builds in Rattle's unproved mode. The parent package's
proofs cover its own pure definitions only. No root build, proof target,
baseline or release status changes here.

The record, marker and bounded RESP operations also have behavioral
tests only. Concurrent take tests cover one isolated Redis primary.

The lease adapter has behavioral checks for concurrent claims, all-scope
renewal, expiry and late disconnects. These checks use a single isolated
Redis primary and provide no proof of availability or partition behavior.

Static script execution has behavioral tests for request limits, malformed
and oversized responses and a live round trip. Application scripts require
their own tests and review. No termination or latency guarantee is provided.

A loopback peer verifies two serial operations share one connection,
then returns a malformed reply and checks the next operation arrives on
a fresh socket without a replay. Live timings are diagnostic only.
