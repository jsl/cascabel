# Supervised service

Run a single service under the external Linux launcher with Python 3.

```sh
python3 runtime/supervision/supervise.py --host 127.0.0.1 --port 3000 \
  --restarts 3 --window 5 --startup 15 --grace 10 --backoff .2 --max-backoff 2 -- ./my-worker
```

The parent owns one listener until shutdown. It passes a copy and a private
control socket to each fresh executable. Use the Rattle worker adapter from
main exactly once under this launcher. The unsafe precondition is ownership of
both inherited descriptors. No request or tenant chooses those descriptors.
Create database pools, TLS state and application resources inside init.
Returning successfully signals initialized readiness to the parent. An external
readiness probe may additionally exercise request dispatch and dependencies.

Pass a deployment coordinator's shutdown_signal() or an Arc<AtomicBool>
initialized to false. The control thread sets it on parent shutdown or control
loss. Supply the inherited listener and flag to the bounded listener in the
serve callback. Set its grace below the parent's hard deadline and turn a false
drain result into an error. Exit main when run returns. Do not nest this with
the legacy fork supervisor. See tests/worker.rs for the executable protocol.

The parent prints lifecycle events on stdout and sends child output to stderr.
A child exit outside shutdown, even a clean one, spends the restart budget.
With the defaults the fourth failure within five seconds exceeds it. If no worker
was ever ready, the parent then escalates: it exits with status 1. After a worker
was ready, the parent goes on and prints throttled: the wait doubles per failure
from --backoff up to --max-backoff, and stays there. A --backoff larger than
--max-backoff is used as it is. From then on every failure,
however rare, prints throttled, until a worker has been ready for --window seconds.
The wait is then --backoff again (with --restarts 0, twice --backoff).
A panic ends the whole worker, so a request that causes one could otherwise stop
the service. The listener stays open and queues clients during the wait. Alert on
throttled. With --escalate the parent exits whenever the budget is spent, for a
deployment whose outer supervisor should decide. The parent
kills and reaps a child exceeding startup or drain time. A crash loses active
connections and volatile state. Durable state must be reopened. Single process
workers own their threads and must not leave independent child processes.
This launcher has no post-readiness hang detection. Use an external liveness
check. Parent behavior is tested, outside the Rattle proof.

Run runtime/supervision/check.sh for startup failure, hung startup, process
crashes, state reopening, restart exhaustion, throttled restarts, normal stop and forced drain.
