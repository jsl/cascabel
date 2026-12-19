// A small SSE client over Node's fetch streaming (no packages), for the live test of
// the cascabel lane: it reads /_cascabel/events, calls save_lap through
// /_cascabel/rpc/save_lap like runtime.js does (§7.1: POST, JSON, X-Cascabel-Sig), and
// checks that the event for that call arrives with the next id and the returned count.
//
//   node sse_client.js http://127.0.0.1:PORT
"use strict";
const base = process.argv[2];
const SIG = "7144cc62abb20877", KEY = "laps.975604f5868c7ef3";
function fail(msg) { console.error("sse_client: FAIL " + msg); process.exit(1); }

async function* frames(res) {
  const reader = res.body.getReader();
  const dec = new TextDecoder();
  let buf = "";
  for (;;) {
    const { value, done } = await reader.read();
    if (done) return;
    buf += dec.decode(value, { stream: true });
    let at;
    while ((at = buf.indexOf("\n\n")) >= 0) {
      const block = buf.slice(0, at); buf = buf.slice(at + 2);
      const f = { id: null, event: "message", data: [] };
      for (const line of block.split("\n")) {
        const c = line.indexOf(":");
        const k = c < 0 ? line : line.slice(0, c);
        const v = c < 0 ? "" : line.slice(c + 1).replace(/^ /, "");
        if (k === "id") f.id = v; else if (k === "event") f.event = v; else if (k === "data") f.data.push(v);
        else if (k === "retry") f.retry = v;
      }
      yield f;
    }
  }
}

async function call(args, sig) {
  const r = await fetch(base + "/_cascabel/rpc/save_lap", {
    method: "POST", headers: { "Content-Type": "application/json", "X-Cascabel-Sig": sig || SIG }, body: JSON.stringify(args) });
  return { status: r.status, body: await r.json() };
}

(async () => {
  const ac = new AbortController();
  const timer = setTimeout(() => { ac.abort(); fail("timeout"); }, 10000);
  const res = await fetch(base + "/_cascabel/events?ch=" + KEY, { signal: ac.signal });
  if (res.status !== 200 || res.headers.get("content-type") !== "text/event-stream") fail("stream status " + res.status);
  if (res.headers.get("content-length") !== null) fail("stream has a Content-Length");
  const it = frames(res);
  let f = (await it.next()).value;
  if (f.retry !== "2000") fail("first frame is not retry: " + JSON.stringify(f));
  f = (await it.next()).value;
  if (f.event !== "resync") fail("no resync first: " + JSON.stringify(f));
  const [epoch, head] = f.id.split(".");
  const stale = await call({ elapsed_ms: 1 }, "0000000000000000");
  if (stale.status !== 409 || stale.body.err !== "stale") fail("stale: " + JSON.stringify(stale));
  const bad = await call({ elapsed_ms: -1 });
  if (bad.status !== 422 || JSON.stringify(bad.body) !== '{"err":"invalid","issues":[["elapsed_ms","too_small","too_small"]]}') fail("422: " + JSON.stringify(bad));
  const ok = await call({ elapsed_ms: 4242 });
  if (ok.status !== 200 || typeof ok.body.ok.count !== "number") fail("call: " + JSON.stringify(ok));
  for (;;) {
    f = (await it.next()).value;
    if (f.event === "hb") continue;
    break;
  }
  const want = epoch + "." + (Number(head) + 1);
  if (f.event !== "c-laps" || f.id !== want) fail("event " + JSON.stringify(f) + ", want id " + want);
  const v = JSON.parse(f.data.join("\n"));
  if (v.count !== ok.body.ok.count || Object.keys(v).length !== 1) fail("event data " + f.data);
  clearTimeout(timer);
  ac.abort();
  console.log("sse_client: resync at " + f.id.replace(/\.\d+$/, "." + head) + ", 409 stale, 422 too_small, call -> count " + ok.body.ok.count + ", event " + f.event + " id " + f.id + " data " + f.data[0]);
  process.exit(0);
})().catch((e) => { if (e.name !== "AbortError") fail(String(e)); });
