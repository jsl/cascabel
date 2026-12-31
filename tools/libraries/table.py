#!/usr/bin/env python3
"""The table at the top of docs/libraries.md, generated from what the runs wrote.

    python3 tools/libraries/table.py VERIFY_OUTPUT.md > table.md

VERIFY_OUTPUT.md is what ./verify.sh printed (its Markdown table). Each library's
status.json gives the counts (written by that folder's check-with-rattle.sh from its last
run with its verified build; the root check puts it back after its own unproved run). The
Proved column is ONLY verify.sh's verdict per crate in this repository: a lane's own
verified build in a scratch module is not counted here.
"""
import json
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

# (folder, purpose, what an app declares, Bazel targets, trusted). Hand-written; the rest is read.
LIBRARIES = [
    ("crypto", "Hashes, MACs, KDFs, AEAD (XChaCha20-Poly1305), constant-time compare, typed keys",
     "a `KeyDecl` per key and its setting", ["//crypto:cascabel_crypto", "//crypto/shell:cascabel_crypto_shell"],
     "SHA-2, HMAC, HKDF, PBKDF2, Poly1305 (test vectors); getrandom"),
    ("observe", "Structured logs with declared redaction, bounded metrics, health",
     "events (fields and their redaction), metrics and their label enums, health checks",
     ["//observe:cascabel_observe", "//observe/shell:cascabel_observe_shell"], "the shell (sinks, clock, registry)"),
    ("civil", "Dates, times, instants, zones, ISO 8601 / RFC 3339",
     "a `CivilDecl`: default zone, allowed zones, the policy for skipped and repeated local times",
     ["//civil:cascabel_civil", "//civil/tz:cascabel_civil_tz", "//civil/shell:cascabel_civil_shell"],
     "the generated zone table; the system clock"),
    ("money", "Decimals, currencies as types, named rounding, tax lines, allocation",
     "a `MoneyDecl`: money fields, tax rules, conversions", ["//money:cascabel_money", "//money/decl:cascabel_money_decl"],
     "the hand-copied ISO 4217 table"),
    ("jobs", "Durable background jobs, retries, leases, cron and interval schedules",
     "a `JobDecl` per kind (attempts, backoff, timeout, uniqueness), handlers, schedule entries",
     ["//jobs:cascabel_jobs", "//jobs/worker:cascabel_jobs_worker"], "db_runtime, SQLite, the system clock"),
    ("mail", "Email messages (no header injection) and SMTP that requires TLS for credentials",
     "a `MailDecl` per message (typed arguments, subject, body); the mailer", ["//mail:cascabel_mail", "//mail/mailer:cascabel_mailer"],
     "the transport's `is_encrypted()`; the relay"),
    ("fetch", "Outbound HTTP to declared endpoints only (SSRF refused); signed webhooks in and out",
     "an `OutboundDecl` of endpoints; a `WebhookDecl` per inbound hook",
     ["//fetch:cascabel_fetch", "//fetch/webhook:cascabel_webhook", "//fetch/shell:cascabel_fetch_shell"],
     "authz's SHA-256/HMAC; resolver, sockets"),
    ("files", "Multipart uploads, content sniffing, content-addressed storage, safe downloads",
     "an `UploadDecl` per field (kinds, size)", ["//files:cascabel_files", "//files/store:cascabel_files_store"],
     "rename/fsync atomicity; authz's SHA-256"),
    ("ratelimit", "Sliding window, token bucket and sign-in lockout limits",
     "a `LimitsDecl`: limits, lockouts, sign-in gates", ["//ratelimit:cascabel_ratelimit", "//ratelimit/shell:cascabel_ratelimit_shell"],
     "the shell's mutex and clock; authz's HMAC"),
    ("lists", "Filtered, sorted, keyset-paged lists and CSV export, tenant first",
     "a `list(name, ENTITY)` per list: filters, sorts, search, hidden fields, page size",
     ["//lists:cascabel_lists", "//lists/web:cascabel_lists_web"], "db_query's SQL rendering; the web shell"),
    ("admin", "A back office derived from the schema and the policy",
     "an `AdminDecl`: per entity the field kinds and the operations", ["//admin:cascabel_admin", "//admin/web:cascabel_admin_web"],
     "the shell; db_runtime transactions"),
    ("flash", "Signed one-shot flash cookies after redirects and typed error pages (404–503)",
     "a `Catalogue` of named messages, a `FlashKey`, and `ErrorPages`", ["//flash:cascabel_flash"],
     "crypto's HMAC-SHA-256 and hex unforgeability"),
    ("accounts", "Account sign-up, verification, password reset, resend, and session epoch revocation",
     "an `AccountsDecl` (policies, token lifetimes, throttles, mail queue)", ["//accounts:cascabel_accounts", "//accounts/shell:cascabel_accounts_shell"],
     "the shell (SQLite store, throttles, sealed mail outbox, authz PBKDF2)"),
    ("testkit", "In-process test client, factories, the policy matrix, seeded properties",
     "nothing; tests use it", ["//testkit:cascabel_testkit", "//testkit/shell:cascabel_testkit_shell"],
     "that `Router::handle` matches the socket path"),
]


def verdicts(path):
    out = {}
    for line in open(path):
        m = re.match(r"\| `(//[^`]+)` \| ([^|]+) \|", line)
        if m:
            out[m.group(1)] = m.group(2).strip()
    return out


def short(verdict):
    if verdict == "proved":
        return "proved"
    if verdict.startswith("blocked by"):
        return "blocked (" + ", ".join(x.split(":")[-1] for x in verdict[len("blocked by "):].split()) + ")"
    if verdict.startswith("built unproved"):
        return "not proved (proved = False)"
    return verdict


def number(v):
    if isinstance(v, bool):
        return None
    if isinstance(v, int):
        return v
    if isinstance(v, dict) and isinstance(v.get("passed"), int):
        return v["passed"]
    return None


def tested(status):
    """Self-check counts (the keys that name checks), must-not-compile and planted bugs."""
    t = status.get("tested", {})
    # The agent report records refusals separately from the total and the unchecked demos.
    # Library check scripts can use one of the older names for the refusal count.
    refused = None
    for key in ("must_not_compile_refused", "broken_demos_refused", "broken_refused", "must_not_compile"):
        refused = number(t.get(key))
        if refused is not None:
            break
    checks = None
    for k, v in t.items():
        if k == "selfcheck_binaries":
            continue
        n = number(v)
        if n is None:
            continue
        if not re.search(r"broken|must_not|refused|planted|mutants|failed|mismatch|rows|lines|runs|restart|total|live_sink", k):
            checks = (checks or 0) + n   # each counted run; a subset (reference lines, live cases) is not added again

    planted = t.get("planted_refused")
    if type(planted) is int:
        return checks, refused, planted

    planted = None
    for k in ("planted_bugs_refused", "mutants_refused", "planted_bugs_refused_by_verified_build"):
        if type(status.get(k)) is int:
            planted = status[k]
        if type(t.get(k)) is int:
            planted = t[k]
    pb = t.get("planted_bugs")
    if isinstance(pb, dict) and type(pb.get("refused")) is int:
        planted = pb["refused"]
    elif isinstance(pb, str):
        m = re.match(r"(\d+) of", pb)
        planted = int(m.group(1)) if m else planted
    return checks, refused, planted


def main():
    v = verdicts(sys.argv[1])
    print("| Library | Purpose | An app declares | Proved (`verify.sh`) | Tested | Trusted | Use |")
    print("|---|---|---|---|---|---|---|")
    for folder, purpose, declares, targets, trusted in LIBRARIES:
        status = json.load(open(os.path.join(ROOT, folder, "status.json")))
        crates = "; ".join("`%s` %s" % (t.split(":")[-1], short(v.get(t, "not in the run"))) for t in targets)
        checks, refused, planted = tested(status)
        bits = []
        if checks is not None:
            bits.append("%s checks" % format(checks, ","))
        if refused is not None:
            bits.append("%d must-not-compile refused" % refused)
        if planted is not None:
            bits.append("%d planted bugs refused" % planted)
        print("| [`%s/`](../%s/) | %s | %s | %s | %s | %s | [USAGE](../%s/USAGE.md) |"
              % (folder, folder, purpose, declares, crates, "; ".join(bits), trusted, folder))
    print("| [`tools/agent/`](../tools/agent/) | One-command check reports, status, scaffolds for agents | "
          "`crates.txt`, `// expect:` lines in `broken/`, `planted.json` | (Python tools; nothing to prove) | "
          "23 unit tests | text-level parsing of tool output | [README](../tools/agent/README.md) |")


if __name__ == "__main__":
    main()
