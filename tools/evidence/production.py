#!/usr/bin/env python3
"""Exercise an exact supervised web binary against the private SQLite fixture."""
import argparse
import ast
import contextlib
from concurrent.futures import ThreadPoolExecutor
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import secrets
import select
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time

import application
import check
import release
import verdict

ROOT = check.ROOT
APP = ROOT / "examples/production_evidence"
WEB = "//examples/production_evidence:production_evidence"
STORE = "//examples/production_evidence/store:production_store"
SQLITE = ROOT / "db/sqlite"
# The only executables with a SQLite verdict. Each is conditional on the foreign assumptions
# below and links the pinned amalgamation. The fixture this harness runs is neither of them.
SQLITE_CHECK = "//db/sqlite/check:check"
SQLITE_VERDICT = "//db/sqlite/verdict:sqlite_verdict"
VERDICTS = (SQLITE_CHECK, SQLITE_VERDICT)
# Only the archived graphs at this revision share a headerless inventory.
HEADERLESS_RATTLE = "3237c1496bb7566637d2bacf51c67d8c984d4e56"
CHECK_INVENTORY = SQLITE/"check/check.verdict.axioms"
AXIOM_PREFIX = "db_sqlite::ffi::"
FIXTURE_ASSURANCE = "tested only, no binary verdict"
CHECKS = ("startup", "authorization", "commit", "replay", "delivery", "replacement",
          "drain", "migration", "restore", "binding")
DOCUMENT = "/documents/41"
PDF = b"%PDF-1.7 approval fixture"
DIGEST = application.digest


def require(condition, message):
    if not condition:
        raise ValueError(message)


class SQLite:
    """Private, serial command mailbox. No SQL or file names come from HTTP."""

    def __init__(self, root, adapter, env):
        self.root, self.adapter, self.env = root, adapter, env
        self.db = root / "app.sqlite3"
        self.stop = threading.Event()
        self.hold = threading.Event()
        self.admitted = threading.Event()
        self.resume = threading.Event()
        self.failure = None

    def run(self, mode, expected=0):
        result = subprocess.run([self.adapter, mode], env=self.env, cwd=self.root,
                                stdout=subprocess.PIPE, text=True, timeout=6)
        require(result.returncode == expected, f"adapter {mode} exited {result.returncode}")
        return result.stdout.strip()

    def rows(self, path=None):
        with contextlib.closing(sqlite3.connect((path or self.db).as_uri()+"?mode=ro", uri=True)) as db:
            require(db.execute("pragma integrity_check").fetchall() == [("ok",)], "database integrity")
            require(not db.execute("pragma foreign_key_check").fetchall(), "foreign keys")
            return (db.execute("select * from approval order by id").fetchall(),
                    db.execute("select * from cascabel_receipt order by id").fetchall())

    def service(self):
        try:
            while not self.stop.wait(.005):
                for path in (self.root / "rpc").glob("*.request"):
                    op = path.read_text()
                    path.unlink()
                    if op in ("status", "approve 1 1 41"):
                        if self.hold.is_set() and op == "status":
                            self.admitted.set()
                            require(self.resume.wait(3), "held read timed out")
                        answer = self.run(op)
                    else:
                        action, name = op.split()
                        require(name == "snapshots/.app-1000.sqlite3.tmp", "snapshot path")
                        dest = self.root / name
                        if action == "snapshot":
                            with contextlib.closing(sqlite3.connect(self.db)) as source:
                                with contextlib.closing(sqlite3.connect(dest)) as target:
                                    source.backup(target)
                        else:
                            require(action == "verify" and self.rows(dest) == self.rows(), "snapshot mismatch")
                        answer = "ok"
                    tmp = path.with_suffix(".answer")
                    tmp.write_text(answer)
                    tmp.rename(path.with_suffix(".reply"))
        except Exception as error:
            self.failure = error

    def delivery(self):
        # Interrupt between the durable enqueue and acknowledging the command.
        self.run("interrupt", 42)
        require(self.rows()[1][0][-1] == 1, "interrupted receipt was acknowledged")
        # Fork both durable stores at exactly the interruption point. A revoked
        # member must produce no effect, even from the already queued parcel.
        branch = self.root/"revoked"
        (branch/"delivered").mkdir(parents=True)
        for name in ("app.sqlite3", "queue.sqlite3"):
            with contextlib.closing(sqlite3.connect(self.root/name)) as src:
                with contextlib.closing(sqlite3.connect(branch/name)) as dst:
                    src.backup(dst)
        revoked = SQLite(branch, self.adapter, self.env)
        require(revoked.run("deliver") == "true true 1", "revoked job was never examined")
        require(not list((branch/"delivered").iterdir()), "revoked job applied")
        require(self.run("deliver") == "true true 1", "missing scoped work")
        require(self.run("deliver") == "false false 1", "repeated delivery")
        require(self.rows()[1][0][-1] == 0, "receipt remains pending")
        effects = {p.name: p.read_bytes() for p in (self.root / "delivered").iterdir()}
        require(effects == {"command_42_1": b"approve"}, "wrong delivery key, payload or count")

    def migrate(self):
        original, receipts = self.rows()
        require(self.run("upgrade") == "upgraded", "migration")
        require(self.rows(self.root / "before.sqlite3") == (original, receipts), "pre-migration copy")
        require(self.rows() == ([row + (None,) for row in original], receipts), "migration changed data")
        require(self.run("approve 1 1 41") == "1 true", "lost receipt after migration")

    def snapshot(self, web):
        with contextlib.closing(sqlite3.connect(self.db)) as live:
            require(live.execute("pragma journal_mode").fetchone() == ("wal",), "expected WAL")
            live.execute("begin immediate")
            live.execute("update approval set revision=4")
            live.commit()
            require(Path(str(self.db)+"-wal").stat().st_size > 0, "missing online WAL")
            subprocess.run([web, "--snapshot"], cwd=self.root, env=self.env, timeout=9, check=True)
            restored = self.rows(self.root / "restored.sqlite3")
            require(restored == self.rows() and restored[0] == [(1, 1, 1, 41, 4)], "restored WAL data")


class Live:
    def __init__(self, root, env, web, port, supervise):
        self.port, self.env = port, env
        self.p = subprocess.Popen([sys.executable, ROOT/"runtime/supervision/supervise.py",
                                   "--port", str(port), *supervise, "--", web],
                                  cwd=root, env=env, stdout=subprocess.PIPE, bufsize=0)

    def event(self, name, expected=None):
        require(select.select([self.p.stdout], [], [], 9)[0], f"timeout waiting for {name}")
        line = self.p.stdout.readline().decode().split()
        require(len(line) == 2 and line[0] == name, f"expected supervisor {name}")
        value = int(line[1])
        require(expected is None or value == expected, f"unexpected {name}")
        return value

    def request(self, path, cookie=None, status=200, body=None, **headers):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=6)
        try:
            headers.update(Host="localhost", Origin="http://localhost")
            if cookie:
                headers["Cookie"] = cookie
            conn.request("POST" if body is not None else "GET", path, body, headers)
            response = conn.getresponse()
            data = response.read()
            require(response.status == status, f"{path} expected {status}, got {response.status}")
            return data, response
        finally:
            conn.close()

    def login(self, user):
        _, response = self.request("/login", body=b"", **{"X-Fixture-Login": self.env[f"LOGIN_{user}"]})
        cookie = response.getheader("Set-Cookie", "")
        require("HttpOnly" in cookie and "SameSite=Lax" in cookie, "session attributes")
        return cookie.split(";")[0]

    def owner(self):
        cookie = self.login(1)
        html, _ = self.request(DOCUMENT, cookie)
        tokens = re.findall(rb'name="_csrf" value="([a-f0-9]+)"', html)
        require(len(tokens) == 1 and b'action="/documents/41"' in html, "typed approval form")
        return cookie, tokens[0]

    def approve(self, cookie, token, status=200):
        return self.request(DOCUMENT, cookie, status, b"_csrf="+token,
                            **{"Content-Type": "application/x-www-form-urlencoded"})[0]

    def counts(self, cookie, n):
        data, response = self.request("/api/approval", cookie)
        require(response.getheader("Content-Type").startswith("application/json"), "JSON type")
        require(json.loads(data) == {"approvals": n, "receipts": n}, "API totals")

    def restart(self, worker):
        with os.fdopen(os.pidfd_open(worker), "rb", buffering=0) as fd:
            signal.pidfd_send_signal(fd.fileno(), signal.SIGKILL)
        self.event("down", worker)
        replacement = self.event("starting")
        require(replacement != worker, "same worker")
        self.event("ready", replacement)
        return replacement

    def shutdown(self, worker, cookie, resume):
        start = time.monotonic()
        self.p.terminate()
        self.event("draining", worker)
        # The supervisor has closed its copy of the socket. The worker's production gate
        # keeps answering on the inherited listener while the held read is admitted.
        for _ in range(3):
            probe = json.loads(self.request("/readyz", status=503)[0])
            require(probe["status"] == "not_ready" and probe["in_flight"] == 1,
                    "held read is not the only admitted request")
            self.request("/livez")
            self.request(DOCUMENT, cookie, 503)
            time.sleep(.03)
        resume.set()
        require(self.p.wait(timeout=5) == 0 and time.monotonic()-start < DRAIN_BOUND, "unbounded drain")
        with socket.socket() as probe:
            probe.settimeout(.5)
            require(probe.connect_ex(("127.0.0.1", self.port)) != 0, "listener still open")

    def close(self):
        if self.p.poll() is None:
            self.p.terminate()
            try:
                self.p.wait(timeout=6)
            except subprocess.TimeoutExpired:
                self.p.kill()
                self.p.wait()
        self.p.stdout.close()


def scenarios(live, storage, root, web):
    done = []
    live.event("listening", live.port)
    worker = live.event("starting")
    live.event("ready", worker)
    live.request("/readyz")
    live.request("/livez")
    spec = json.loads(live.request("/openapi")[0])
    operation = spec["paths"]["/api/approval"]["get"]
    require(operation["operationId"] == "approvalStatus", "API declaration")
    schema = operation["responses"]["200"]["content"]["application/json"]["schema"]
    require(set(schema["required"]) == {"approvals", "receipts"} and
            all(schema["properties"][k]["type"] == "integer" for k in schema["required"]),
            "response schema")
    live.request("/login", status=413, body=b"x"*8193)
    done.append("startup")

    cookie, token = live.owner()
    manager, other, peer = map(live.login, (2, 3, 4))
    require(live.request(DOCUMENT, manager)[0] == b"view only", "manager policy")
    live.request(DOCUMENT, other, 404)
    live.request(DOCUMENT, peer, 404)
    live.request("/documents/42", other)
    live.request("/documents/42", manager, 404)
    live.request("/api/approval", other, 404)
    for refused in (manager, peer, other):
        valid_token = live.request("/session", refused)[0]
        live.approve(refused, valid_token, 404)
    live.approve(cookie, b"", 403)
    second, _ = live.owner()
    live.approve(second, token, 403)
    (root/"epoch-1").write_text("2")
    live.request(DOCUMENT, cookie, 401)
    live.request(DOCUMENT, second, 401)
    cookie, token = live.owner()
    live.counts(cookie, 0)
    done.append("authorization")

    body = (b'--t\r\nContent-Disposition: form-data; name="file"; filename="approval.pdf"\r\n'
            b'Content-Type: application/pdf\r\n\r\n' + PDF + b'\r\n--t--\r\n')
    digest, _ = live.request("/attachment", cookie, body=body, **{
        "Content-Type": "multipart/form-data; boundary=t", "X-Cascabel-Csrf": token.decode()})
    require(digest.decode() == hashlib.sha256(PDF).hexdigest(), "upload digest")
    live.request("/attachment", other, 404)
    require(live.approve(cookie, token) == b"committed 1", "first approval")
    original = storage.rows()
    receipt = original[1]
    require(original[0] == [(1, 1, 1, 41)] and len(receipt) == 1 and
            receipt[0][:5] == (1, 1, 1, "0:1:41:approve_v1", "approval_41") and
            receipt[0][5] == receipt[0][7] and receipt[0][6] == (1).to_bytes(8,"little")
            and receipt[0][8] == 1, "approval and receipt disagree")
    live.counts(manager, 1)
    done.append("commit")
    require(live.approve(cookie, token) == b"replayed 1" and storage.rows() == original, "replay")
    done.append("replay")
    storage.delivery()
    done.append("delivery")
    replacement = live.restart(worker)
    cookie, token = live.owner()
    live.counts(cookie, 1)
    require(live.approve(cookie, token) == b"replayed 1", "replacement lost receipt")
    require(live.request("/attachment", cookie)[0] == PDF, "replacement lost upload")
    done.append("replacement")
    # Pin a real read inside admission. The readiness and refusal probes must
    # progress while it waits. The admitted operation must finish successfully.
    storage.hold.set()
    with ThreadPoolExecutor(max_workers=1) as pool:
        pending = pool.submit(live.counts, cookie, 1)
        try:
            require(storage.admitted.wait(2), "read never admitted")
            live.shutdown(replacement, cookie, storage.resume)
            pending.result(timeout=2)
        finally:
            storage.resume.set()
    done.append("drain")
    storage.migrate()
    done.append("migration")
    storage.snapshot(web)
    done.append("restore")
    return done


def exercise(root, web, adapter, env, port, supervise):
    for name in ("rpc", "delivered"):
        (root/name).mkdir()
    (root/"membership-1").write_text("1 member")
    for user in range(1,5):
        (root/f"epoch-{user}").write_text("1")
    storage = SQLite(root, adapter, env)
    thread = threading.Thread(target=storage.service)
    thread.start()
    try:
        with contextlib.closing(Live(root, env, web, port, supervise)) as live:
            return scenarios(live, storage, root, web)
    finally:
        storage.stop.set()
        thread.join()
        if storage.failure:
            raise storage.failure


# One reviewed inventory serves every loopback port in this range. The binary reads the
# requested port from PORT_ENV for both `--manifest` and the supervised worker (the
# supervisor forwards its environment), so the plan always declares the port under test.
PORTS = range(39200, 39300)
DEFAULT_PORT = 39264
PORT_ENV = "PRODUCTION_EVIDENCE_PORT"


def environment(port=DEFAULT_PORT):
    require(port in PORTS, "port outside the reviewed loopback range")
    return dict(os.environ, **{name: secrets.token_hex(32) for name in
                ("SESSION_KEY", "FIXTURE_KEY", "LOGIN_1", "LOGIN_2", "LOGIN_3", "LOGIN_4")},
                **{PORT_ENV: str(port)})


# Surfaces reachable in these two configured graphs. Some packages contain both a
# domain library and a separately classified shell. Do not infer one from the other.
LAYERS = (
    "core json crypto db/schema concurrency ws media_type",
    "authz db/query db/runtime api client/expr files jobs jobs/worker observe scope/rule scope/command server/csrf",
    "server runtime/dispatch runtime/supervision",
    "link/commands link/commands/jobs link/scoped_jobs",
    "observe/shell api/shell",
    "accounts flash",
    "deploy deploy/shell runtime/production examples/production_evidence examples/production_evidence/store",
)
# The secure router still exposes these two optional libraries directly.
REVIEWED_EDGES = {("server", "accounts"), ("server", "flash")}


def layers(build):
    rank = {pkg: i for i, group in enumerate(LAYERS) for pkg in group.split()}
    for name, rule in build["proof_targets"].items():
        if not name.startswith("//"):
            continue
        package = name[2:].split(":")[0]
        require(package in rank, f"unclassified package {package}")
        for dep in rule["requires"]:
            if dep.startswith("//"):
                provider = dep[2:].split(":")[0]
                require(provider in rank and (rank[provider] <= rank[package] or
                        (package, provider) in REVIEWED_EDGES), f"layer violation {name} -> {dep}")


# The web fixture must serve only through the canonical production runtime. A direct
# listener or worker dependency would let it bypass the plan, gate and drain contract.
CANONICAL = "//runtime/production:cascabel_production"
BYPASS = ("//runtime/dispatch:", "//runtime/supervision:")


def canonical_runtime(build):
    package = WEB[2:].split(":")[0]
    own = [n for n in build["proof_targets"] if n.startswith("//") and n[2:].split(":")[0] == package]
    require(WEB in own, "missing web proof target")
    for name in own:
        requires = build["proof_targets"][name]["requires"]
        require(CANONICAL in requires, f"{name} bypasses {CANONICAL}")
        require(not any(dep.startswith(BYPASS) for dep in requires), f"{name} serves outside the plan")
    require(CANONICAL in build["proof_targets"], "canonical runtime not in verified graph")


PLAN_SCHEMA = "cascabel-production-plan/1"
PLAN_KEYS = ("schema transport bind_addr max_connections max_per_peer_connections max_tls_handshakes "
             "max_request_bytes max_aggregate_request_bytes max_response_bytes max_pending_requests "
             "max_pending_bytes worker_threads max_db_conns max_outbound_conns max_stream_subscribers "
             "handshake_timeout_ms read_timeout_ms handler_timeout_ms drain_grace_ms "
             "restart_max_restarts restart_window_ms trusted_proxy_cidrs trusted_proxy_loopback "
             "livez_path readyz_path require_deps_healthy fail_closed_on_drain").split()
BODY_LIMIT = 8192
DRAIN_BOUND = 4.0


def production_plan(manifest, port):
    """Parse the binary's own ProductionPlan manifest and derive supervisor flags from it."""
    require(len(manifest) > len(PLAN_KEYS), "truncated manifest")
    pairs = [line.split("=", 1) for line in manifest[:len(PLAN_KEYS)+1]]
    require(all(len(p) == 2 for p in pairs), "malformed plan manifest")
    require([k for k, _ in pairs] == PLAN_KEYS + ["body_limit"], "plan manifest keys or order")
    plan = dict(pairs)
    require(plan["schema"] == PLAN_SCHEMA and plan["transport"] == "plain_tcp", "plan transport")
    require(plan["bind_addr"] == f"127.0.0.1:{port}", "plan is not bound to the supervised port")
    require(plan["trusted_proxy_cidrs"] == "0" and plan["trusted_proxy_loopback"] == "false",
            "loopback fixture must trust no forwarding proxy")
    require((plan["livez_path"], plan["readyz_path"], plan["fail_closed_on_drain"]) ==
            ("/livez", "/readyz", "true"), "probe policy")
    require(int(plan["body_limit"]) == BODY_LIMIT, "oversized-body probe depends on body limit")
    numbers = {k: int(v) for k, v in plan.items() if k.startswith(("max_", "worker", "restart_")) or
               k.endswith("_ms")}
    require(all(v > 0 for k, v in numbers.items() if k != "restart_max_restarts"), "zero budget")
    # Mirror ProductionPlan::supervise_args: the supervisor gets 500 ms above drain_grace_ms.
    grace = (numbers["drain_grace_ms"] + 500) / 1000
    require(grace < DRAIN_BOUND, "plan drain exceeds the evidence bound")
    return ["--restarts", str(numbers["restart_max_restarts"]),
            "--window", f"{numbers['restart_window_ms'] / 1000:.3f}", "--grace", f"{grace:.3f}"]


BIND_INDEX = PLAN_KEYS.index("bind_addr")
NORMALIZED_BIND = "bind_addr=127.0.0.1:<evidence-port>"


def normalize(manifest, port):
    """Replace only the volatile loopback port, after proving the binary bound exactly it."""
    require(port in PORTS, "port outside the reviewed loopback range")
    binds = [i for i, line in enumerate(manifest) if line.startswith("bind_addr=")]
    require(binds == [BIND_INDEX], "plan manifest must declare exactly one bind address")
    actual = manifest[BIND_INDEX][len("bind_addr="):]
    require(actual == f"127.0.0.1:{port}",
            f"binary bound {actual!r}, not the requested loopback port {port}")
    return manifest[:BIND_INDEX] + [NORMALIZED_BIND] + manifest[BIND_INDEX+1:]


def declarations(ffi):
    """Names of the foreign imports declared in db/sqlite/src/ffi.rt."""
    names = re.findall(r"^\s*pub (?:safe|unsafe) fn (\w+)\(", ffi, re.M)
    require(names and len(names) == len(set(names)), "missing or repeated SQLite import")
    return sorted(names)


def assumptions(bzl):
    """SQLITE_AXIOMS of db/sqlite/axioms.bzl: one full path per import, never a pattern."""
    found = [node.value for node in ast.parse(bzl).body if isinstance(node, ast.Assign)
             and [getattr(t, "id", None) for t in node.targets] == ["SQLITE_AXIOMS"]]
    require(len(found) == 1, "expected one SQLITE_AXIOMS list")
    names = ast.literal_eval(found[0])
    require(isinstance(names, list) and names and all(isinstance(n, str) for n in names),
            "SQLITE_AXIOMS is not a list of names")
    require(len(names) == len(set(names)), "repeated SQLite assumption")
    for name in names:
        # A "." would make it a logical axiom and a "*" a pattern. Both are refused.
        require(re.fullmatch(re.escape(AXIOM_PREFIX) + r"\w+", name),
                f"SQLite assumption is not one named import: {name}")
    return sorted(names)


def foreign(ffi, bzl, shim, committed, verdicts, committed_check=None):
    """Bind the declarations, the reviewed list, the trusted C and the generated verdicts."""
    names = declarations(ffi.decode())
    reviewed = assumptions(bzl.decode())
    declared = {AXIOM_PREFIX + name for name in names}
    missing, unexpected = sorted(declared - set(reviewed)), sorted(set(reviewed) - declared)
    require(not missing, f"SQLite import without a reviewed assumption: {missing}")
    require(not unexpected, f"reviewed SQLite assumption without an import: {unexpected}")
    require(sorted(verdicts) == sorted(VERDICTS), "unexpected SQLite verdict roots")
    revisions = {graph["rattle"] for graph in verdicts.values()}
    require(len(revisions) == 1, "SQLite verdicts use different Rattle revisions")
    if revisions == {HEADERLESS_RATTLE}:
        require(committed_check is None and committed.startswith(verdict.HEADING),
                "expected one headerless SQLite inventory at the archived revision")
        committed_check = committed
    else:
        require(committed_check is not None, "missing reviewed check.verdict.axioms")
        # release.collect checks the generated headers against the executables. Only
        # those first lines may differ between the two reviewed inventories.
        require(verdict.body(committed) == verdict.body(committed_check),
                "SQLite verdicts rest on different assumptions")
    digests = {SQLITE_CHECK: hashlib.sha256(committed_check).hexdigest(),
               SQLITE_VERDICT: hashlib.sha256(committed).hexdigest()}
    listed = sorted(re.findall(r"^axiom ([^,\n]+),", committed.decode(), re.M))
    require(listed == reviewed, "committed verdict inventory differs from SQLITE_AXIOMS")
    require(b"its proofs may use these axioms" not in committed, "verdict lists logical axioms")
    for target, graph in verdicts.items():
        require(graph["target"] == target, "unexpected build root")
        require(graph["proof_targets"][target]["kind"] == "_conditional_binary",
                f"{target} is not a conditional verdict")
        flagged = {label: flags["--axiom"] for label, flags in graph["exceptions"].items()
                   if "--axiom" in flags}
        require(flagged == {target: reviewed}, f"{target} assumes other than SQLITE_AXIOMS")
        generated = graph.get("foreign_verdict", {})
        lost = sorted(set(reviewed) - set(generated.get("symbols", ())))
        extra = sorted(set(generated.get("symbols", ())) - set(reviewed))
        require(not lost, f"{target} verdict is missing assumptions: {lost}")
        require(not extra, f"{target} verdict has unexpected assumptions: {extra}")
        require(generated.get("symbols") == reviewed, f"{target} repeated or unsorted assumptions")
        require(generated.get("sha256") == digests[target],
                f"{target} verdict rests on changed assumptions, compare its reviewed .verdict.axioms")
    return {"ffi_sha256": hashlib.sha256(ffi).hexdigest(),
            "shim_sha256": hashlib.sha256(shim).hexdigest(),
            "axioms_sha256": hashlib.sha256(bzl).hexdigest(),
            "inventory_sha256": digests[SQLITE_VERDICT],
            "declarations": names, "assumptions": reviewed}


SQLITE_SOURCES = {"ffi": SQLITE/"src/ffi.rt", "bzl": SQLITE/"axioms.bzl",
                  "shim": SQLITE/"c/cascabel_sqlite.c",
                  "committed": SQLITE/"verdict/sqlite_verdict.verdict.axioms"}


def sqlite_sources(revision):
    sources = {name: path.read_bytes() for name, path in SQLITE_SOURCES.items()}
    if revision != HEADERLESS_RATTLE:
        sources["committed_check"] = CHECK_INVENTORY.read_bytes()
    return sources


def inventory(web, store, manifest, verdicts):
    for graph, target in ((web, WEB), (store, STORE)):
        require(graph["target"] == target, "unexpected build root")
        require(not any("--axiom" in flags for flags in graph["exceptions"].values()), "unexpected axiom")
        layers(graph)
    canonical_runtime(web)
    require(web["proof_targets"][WEB]["kind"] == "_binary", "strict web verdict required")
    require(store["proof_targets"][STORE]["kind"] == "_library", "storage theorem required")
    require(all(graph["rattle"] == web["rattle"] for graph in (store, *verdicts.values())),
            "production evidence uses different Rattle revisions")
    sources = sqlite_sources(web["rattle"])
    return {"web": web, "store": store, "manifest": manifest, "checks": list(CHECKS),
            "sqlite": {
                # The executable this harness runs. It is linked --unproved against the system
                # SQLite library, so it has no verdict and inherits none from `verdicts`.
                "fixture": {"assurance": FIXTURE_ASSURANCE,
                            "library": "system SQLite library, not the pinned amalgamation",
                            "adapter_sha256": DIGEST(APP/"sqlite.rs"),
                            "builder_sha256": DIGEST(check.HERE/"build-sqlite-fixture.sh")},
                "foreign": foreign(verdicts=verdicts, **sources),
                "verdicts": verdicts}}


def bind(expected, observed, completed, before, after):
    for field in ("web", "store", "manifest", "checks", "sqlite"):
        require(expected[field] == observed[field], f"unreviewed {field} change")
    require(completed == list(CHECKS[:-1]), "missing or reordered lifecycle probes")
    require(before == after, "checkout, binary or contract inventory changed during run")
    return list(completed) + ["binding"]


def binary_path():
    checkout = Path(os.environ.get("RATTLE_CHECKOUT", os.path.expanduser("~/src/rattle/rattle"))).resolve()
    override = f"--override_module=rattle={checkout}"
    bazel = os.environ.get("BAZEL", "bazel")
    files = check.output(bazel, "cquery", override, "--output=files", WEB).splitlines()
    require(len(files) == 1 and files[0].endswith("/examples/production_evidence/production_evidence"),
            "expected one web executable")
    return Path(check.output(bazel, "info", override, "execution_root")) / files[0]


def arguments(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=DEFAULT_PORT, choices=PORTS,
                        metavar=f"{PORTS.start}..{PORTS.stop - 1}")
    parser.add_argument("--candidate", action="store_true", help="emit inventory only, never a pass")
    return parser.parse_args(argv)


def main():
    args = arguments()
    base = Path(os.environ.get("CASCABEL_SCRATCH", Path.home() / ".cache/cascabel")).resolve()
    scratch = Path(os.environ.get("TMPDIR", base / "production-evidence")).resolve()
    require(scratch.is_relative_to(base) and not scratch.is_relative_to(ROOT)
            and not scratch.is_relative_to("/tmp"), "use disk-backed TMPDIR under CASCABEL_SCRATCH")
    scratch.mkdir(parents=True, exist_ok=True)
    os.environ["TMPDIR"] = str(scratch)
    revision = application.revision()
    web_graph = release.collect(WEB)
    binary = binary_path()
    web_digest = DIGEST(binary)
    store_graph = release.collect(STORE)
    require((SQLITE/"vendor/sqlite3.c").is_file(),
            "db/sqlite/vendor is missing, run db/sqlite/scripts/fetch-sqlite.sh")
    verdicts = {target: release.collect(target) for target in VERDICTS}
    env = environment(args.port)
    manifest = subprocess.check_output([binary, "--manifest"], env=env, timeout=6, text=True).splitlines()
    supervise = production_plan(manifest, args.port)
    # The same env reaches the supervised worker, and scenarios() requires the supervisor's
    # actual listener to report this port before any lifecycle probe runs.
    observed = inventory(web_graph, store_graph, normalize(manifest, args.port), verdicts)
    require(DIGEST(binary) == web_digest and application.revision() == revision, "build changed")
    if args.candidate:
        print(check.render(observed), end="")
        return
    expected = APP/"expected.json"
    reviewed = json.loads(expected.read_text())
    require(reviewed == observed, "inventory drift, compare --candidate with expected.json")
    with tempfile.TemporaryDirectory(dir=scratch) as folder:
        root = Path(folder)
        build = root/"build"
        build.mkdir()
        sqlite = Path(env.get("LIBSQLITE3", "/usr/lib/x86_64-linux-gnu/libsqlite3.so.0")).resolve()
        env["LIBSQLITE3"] = str(sqlite)
        subprocess.run(["bash", check.HERE/"build-sqlite-fixture.sh", build], env=env, check=True,
                       stdout=sys.stderr, timeout=300)
        adapter = build/"sqlite_fixture"

        def fingerprints():
            return dict(revision=application.revision(), web_sha256=DIGEST(binary),
                        sqlite_fixture_sha256=DIGEST(adapter), sqlite_library_sha256=DIGEST(sqlite),
                        sqlite_shim_sha256=DIGEST(SQLITE_SOURCES["shim"]),
                        sqlite_ffi_sha256=DIGEST(SQLITE_SOURCES["ffi"]),
                        expected_sha256=DIGEST(expected))

        before = fingerprints()
        require(before["revision"] == revision and before["web_sha256"] == web_digest, "binary changed")
        completed = exercise(root, binary, adapter, env, args.port, supervise)
        checks = bind(reviewed, observed, completed, before, fingerprints())
        print(check.render(dict(before, checks=checks, inventory=observed, result="passed")), end="")


if __name__ == "__main__":
    main()
