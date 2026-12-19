"use strict";
// Load, WebSocket fan-out, and supervisor fault-isolation test for the Cascabel epoll reactor.
// Zero external npm dependencies (uses Node 24 built-in http, fs, child_process, WebSocket).
//
//   node server/scripts/load_test.js SERVER_CHECK_BIN SERVER_BOOM_BIN PORT1 PORT2
const http = require("http");
const fs = require("fs");
const { spawn } = require("child_process");

const [
  serverCheckBin,
  serverBoomBin,
  port1Text = "4793",
  port2Text = "4794",
] = process.argv.slice(2);

if (!serverCheckBin || !serverBoomBin) {
  console.error("usage: node load_test.js SERVER_CHECK_BIN SERVER_BOOM_BIN [PORT1] [PORT2]");
  process.exit(2);
}

const port1 = Number(port1Text);
const port2 = Number(port2Text);
const LAPS = "laps.975604f5868c7ef3";
const SIG = "7144cc62abb20877";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(pred, ms) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (pred()) return true;
    await sleep(20);
  }
  return pred();
}

function readProcStatus(pid) {
  const txt = fs.readFileSync(`/proc/${pid}/status`, "utf8");
  const threads = Number((txt.match(/^Threads:\s+(\d+)/m) || [])[1] || 0);
  const rssKb = Number((txt.match(/^VmRSS:\s+(\d+)/m) || [])[1] || 0);
  return { threads, rssKb };
}

function httpGet(port, path) {
  return new Promise((resolve, reject) => {
    const startNs = process.hrtime.bigint();
    const req = http.request(
      { host: "127.0.0.1", port, path, method: "GET", agent: false },
      (res) => {
        const chunks = [];
        res.on("data", (c) => chunks.push(c));
        res.on("end", () => {
          const durMs = Number(process.hrtime.bigint() - startNs) / 1e6;
          resolve({ status: res.statusCode, body: Buffer.concat(chunks).toString("utf8"), durMs });
        });
      }
    );
    req.on("error", reject);
    req.end();
  });
}

function httpPostJson(port, path, headers, bodyObj) {
  return new Promise((resolve, reject) => {
    const payload = Buffer.from(JSON.stringify(bodyObj));
    const req = http.request(
      {
        host: "127.0.0.1",
        port,
        path,
        method: "POST",
        agent: false,
        headers: Object.assign(
          { "Content-Type": "application/json", "Content-Length": payload.length },
          headers || {}
        ),
      },
      (res) => {
        const chunks = [];
        res.on("data", (c) => chunks.push(c));
        res.on("end", () => {
          resolve({ status: res.statusCode, body: Buffer.concat(chunks).toString("utf8") });
        });
      }
    );
    req.on("error", reject);
    req.write(payload);
    req.end();
  });
}

async function waitServerUp(port, path) {
  for (let i = 0; i < 100; i++) {
    try {
      const r = await httpGet(port, path);
      if (r.status === 200) return true;
    } catch (_) {}
    await sleep(30);
  }
  return false;
}

function percentile(sorted, p) {
  if (sorted.length === 0) return 0;
  const idx = Math.min(sorted.length - 1, Math.floor((sorted.length - 1) * p));
  return sorted[idx];
}

async function stopChild(proc) {
  if (!proc || proc.exitCode !== null) return;
  let children = [];
  try {
    const raw = fs.readFileSync(`/proc/${proc.pid}/task/${proc.pid}/children`, "utf8").trim();
    if (raw) {
      children = raw.split(/\s+/).map(Number).filter((n) => n > 0);
    }
  } catch (_) {}
  proc.kill("SIGTERM");
  await new Promise((r) => proc.once("exit", r));
  for (const cpid of children) {
    try {
      process.kill(cpid, "SIGTERM");
    } catch (_) {}
  }
}

(async function main() {
  let srv1 = null;
  let srv2 = null;
  try {
    // -----------------------------------------------------------------------
    // 1. Concurrent HTTP GET throughput + 2. 100-subscriber WebSocket fan-out
    // -----------------------------------------------------------------------
    srv1 = spawn(serverCheckBin, ["--serve", String(port1), "10000", "256"], {
      stdio: ["ignore", "ignore", "ignore"],
    });
    if (!(await waitServerUp(port1, "/"))) {
      throw new Error("server_check --serve did not come up");
    }
    const beforeProc = readProcStatus(srv1.pid);
    console.log(`server pid ${srv1.pid} idle: Threads=${beforeProc.threads}, VmRSS=${beforeProc.rssKb} kB`);

    const CONCURRENCY = 32;
    const TOTAL_REQS = 6400;
    const perWorker = TOTAL_REQS / CONCURRENCY;
    const latencies = [];
    let errors = 0;
    const t0 = process.hrtime.bigint();

    await Promise.all(
      Array.from({ length: CONCURRENCY }, async () => {
        for (let i = 0; i < perWorker; i++) {
          try {
            const res = await httpGet(port1, "/");
            if (res.status !== 200) errors++;
            else latencies.push(res.durMs);
          } catch (_) {
            errors++;
          }
        }
      })
    );

    const wallSec = Number(process.hrtime.bigint() - t0) / 1e9;
    latencies.sort((a, b) => a - b);
    const rps = Math.round(TOTAL_REQS / wallSec);
    const p50 = percentile(latencies, 0.5).toFixed(2);
    const p95 = percentile(latencies, 0.95).toFixed(2);
    const p99 = percentile(latencies, 0.99).toFixed(2);
    const afterHttpProc = readProcStatus(srv1.pid);
    console.log(
      `HTTP GET (${CONCURRENCY} concurrent, ${TOTAL_REQS} reqs): ${rps} req/s, ` +
        `p50=${p50}ms, p95=${p95}ms, p99=${p99}ms, errors=${errors}, Threads=${afterHttpProc.threads}, VmRSS=${afterHttpProc.rssKb} kB`
    );
    if (errors !== 0 || latencies.length !== TOTAL_REQS) {
      throw new Error(`HTTP load test had ${errors} errors`);
    }
    if (afterHttpProc.threads !== 1) {
      throw new Error(`Expected 1 thread after HTTP load, got ${afterHttpProc.threads}`);
    }

    // 2. 100 concurrent WebSocket subscribers
    const SUB_COUNT = 100;
    const EVENT_COUNT = 10;
    const subs = [];
    for (let i = 0; i < SUB_COUNT; i++) {
      const ws = new WebSocket(`ws://127.0.0.1:${port1}/_cascabel/events?ch=${LAPS}`);
      const sub = { ws, opened: false, events: [] };
      ws.onopen = () => {
        sub.opened = true;
      };
      ws.onmessage = (m) => {
        const lines = m.data.split("\n");
        const ev = {};
        for (const line of lines) {
          const idx = line.indexOf(": ");
          if (idx >= 0) ev[line.slice(0, idx)] = line.slice(idx + 2);
        }
        if (ev.event === "c-laps") {
          sub.events.push({ id: ev.id, data: ev.data });
        }
      };
      ws.onerror = () => {};
      subs.push(sub);
    }

    const allOpened = await until(() => subs.every((s) => s.opened), 5000);
    if (!allOpened) {
      throw new Error("Not all 100 WebSocket subscribers opened");
    }
    const duringWsProc = readProcStatus(srv1.pid);
    console.log(
      `100 WebSocket subscribers open: Threads=${duringWsProc.threads}, VmRSS=${duringWsProc.rssKb} kB`
    );
    if (duringWsProc.threads !== 1) {
      throw new Error(`Expected Threads=1 with 100 WS subscribers, got ${duringWsProc.threads}`);
    }

    const pubStart = process.hrtime.bigint();
    for (let i = 1; i <= EVENT_COUNT; i++) {
      const res = await httpPostJson(
        port1,
        "/_cascabel/rpc/save_lap",
        { "X-Cascabel-Sig": SIG },
        { elapsed_ms: i * 100 }
      );
      if (res.status !== 200) {
        throw new Error(`save_lap ${i} returned ${res.status}: ${res.body}`);
      }
    }

    const allReceived = await until(
      () => subs.every((s) => s.events.length >= EVENT_COUNT),
      5000
    );
    const fanoutMs = (Number(process.hrtime.bigint() - pubStart) / 1e6).toFixed(2);
    if (!allReceived) {
      const counts = subs.map((s) => s.events.length);
      throw new Error(`Not all 100 subscribers received ${EVENT_COUNT} events (min=${Math.min(...counts)})`);
    }

    const expected = JSON.stringify(subs[0].events);
    for (let i = 1; i < subs.length; i++) {
      if (JSON.stringify(subs[i].events) !== expected || subs[i].events.length !== EVENT_COUNT) {
        throw new Error(`Subscriber ${i} order/content mismatch`);
      }
    }
    console.log(
      `WS fan-out (${SUB_COUNT} subs x ${EVENT_COUNT} events = ${SUB_COUNT * EVENT_COUNT} deliveries): ` +
        `${fanoutMs}ms, identical order verified, Threads=${readProcStatus(srv1.pid).threads}`
    );

    for (const s of subs) {
      s.ws.close(1000);
    }
    await sleep(100);
    await stopChild(srv1);
    srv1 = null;

    // -----------------------------------------------------------------------
    // 3. Supervisor fault isolation (--serve-boom)
    // -----------------------------------------------------------------------
    srv2 = spawn(serverBoomBin, ["--serve-boom", String(port2)], {
      stdio: ["ignore", "ignore", "ignore"],
    });
    if (!(await waitServerUp(port2, "/ok"))) {
      throw new Error("server_boom --serve-boom did not come up");
    }
    const ok1 = await httpGet(port2, "/ok");
    if (ok1.status !== 200 || ok1.body !== "ok") {
      throw new Error(`Pre-boom GET /ok failed: ${ok1.status}`);
    }

    for (let round = 1; round <= 2; round++) {
      let boomReset = false;
      try {
        await httpGet(port2, "/boom");
      } catch (_) {
        boomReset = true;
      }
      if (!boomReset) {
        throw new Error(`GET /boom round ${round} did not reset connection`);
      }
      const tRecover = process.hrtime.bigint();
      let recovered = null;
      for (let i = 0; i < 50; i++) {
        try {
          const r = await httpGet(port2, "/ok");
          if (r.status === 200 && r.body === "ok") {
            recovered = r;
            break;
          }
        } catch (_) {}
        await sleep(5);
      }
      if (!recovered) {
        throw new Error(`Supervisor failed to recover after /boom round ${round}`);
      }
      const recoverMs = (Number(process.hrtime.bigint() - tRecover) / 1e6).toFixed(2);
      console.log(`fault isolation round ${round}: GET /boom reset -> GET /ok 200 in ${recoverMs}ms`);
    }

    // Wait for supervisor + worker cleanup.
    await stopChild(srv2);
    srv2 = null;
    console.log("load_test: all passed");
  } finally {
    await stopChild(srv1);
    await stopChild(srv2);
  }
})().catch((e) => {
  console.error("FAIL:", e && e.stack ? e.stack : e);
  process.exit(1);
});
