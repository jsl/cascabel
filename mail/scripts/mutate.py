#!/usr/bin/env python3
"""Planted bugs in cascabel_mail: each must make `bazel build //mail:cascabel_mail` fail.

Copies this crate (src, specs, proofs, BUILD.bazel) into a second lane module (MOD, default
$CASCABEL_SCRATCH/lanes/lib-mail/broken, which needs the lane's MODULE.bazel, .bazelrc,
.bazelversion and a `core` symlink), applies one mutation, builds, and reports. Exit 0 only if
every mutant is refused. Prints a JSON line `MUTANTS {...}` for status.json.
"""
import json, os, shutil, subprocess, sys
SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MOD = os.environ.get("MOD", os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "lanes/lib-mail/broken"))
BAZEL = os.environ.get("BAZEL", "bazel")
MUTANTS = [
    ("Text::new lets control bytes (CR, LF) through", "src/text.rt",
     "if bytes.len() > MAX_TEXT || !all_clean(bytes) || !is_utf8(bytes) {",
     "if bytes.len() > MAX_TEXT || !is_utf8(bytes) {"),
    ("Folded::fold writes CR LF without the space (a new header line)", "src/text.rt",
     "        self.bytes.push(10);\n        self.bytes.push(32);\n", "        self.bytes.push(10);\n"),
    ("Address::parse skips the byte check of the local part", "src/text.rt",
     "if !local_syntax(local_part) || !all_addr_safe(local_part) {", "if !local_syntax(local_part) {"),
    ("a header name with a space (Message ID)", "src/message.rt",
     'push_field(&mut out, b"Message-ID", &id);', 'push_field(&mut out, b"Message ID", &id);'),
    ("dot_stuff forgets to double a leading dot", "src/wire.rt",
     "        if start && b == 46 {\n            out.push(46);\n        }\n", ""),
    ("dot_unstuff keeps the stuffed dot", "src/wire.rt",
     "        if start && b == 46 {\n            start = false;\n        } else {",
     "        if start && b == 46 {\n            out.push(b);\n            start = false;\n        } else {"),
    ("wrap76 wraps at 77 columns", "src/wire.rt", "        if col == LINE {", "        if col == LINE + 1 {"),
    ("base64_char maps 62 to '-' (the URL alphabet)", "src/wire.rt",
     "    } else if v == 62 {\n        43", "    } else if v == 62 {\n        45"),
    ("parse_reply reports a reply that is not all there", "src/reply.rt",
     "        if j >= n {\n            return Reply::Incomplete;\n        }\n", ""),
    ("code_at accepts a first digit of 6", "src/reply.rt", "if a < 50 || a > 53 ||", "if a < 50 || a > 54 ||"),
    ("plain-text MAIL when the server offers no STARTTLS", "src/smtp.rt",
     "                return Step::Send(command(b\"STARTTLS\"));\n            }\n            return self.fail(MailError::TlsUnavailable);\n",
     "                return Step::Send(command(b\"STARTTLS\"));\n            }\n"),
    ("AUTH on a transport that is not encrypted", "src/smtp.rt",
     "                return Step::Send(command(b\"STARTTLS\"));\n            }\n            return self.fail(MailError::TlsUnavailable);\n        }",
     "                return Step::Send(command(b\"STARTTLS\"));\n            }\n        }"),
    ("Session::new marks every session a local relay", "src/smtp.rt",
     "            Security::Tls(_) => false,", "            Security::Tls(_) => true,"),
]
# The second smtp mutant also needs the AUTH gate removed.
EXTRA = {"AUTH on a transport that is not encrypted": [(
    "        if !self.tls {\n            return self.fail(MailError::TlsUnavailable);\n        }\n        if self.caps.auth_plain {",
    "        if self.caps.auth_plain {")]}
for f in (".bazelrc", ".bazelversion", "MODULE.bazel", "core"):
    if not os.path.exists(os.path.join(MOD, f)):
        print("no lane module at", MOD, "(needs .bazelrc, .bazelversion, MODULE.bazel and a core symlink)"); sys.exit(2)
only = sys.argv[1:]
results = []
for name, path, old, new in MUTANTS:
    if only and not any(o in name for o in only):
        continue
    dst = MOD + "/mail"
    shutil.rmtree(dst, ignore_errors=True)
    os.makedirs(dst)
    for d in ("src", "specs", "proofs"):
        shutil.copytree(os.path.join(SRC, d), os.path.join(dst, d))
    shutil.copy(os.path.join(SRC, "BUILD.bazel"), dst)
    p = os.path.join(dst, path)
    s = open(p).read()
    edits = [(old, new)] + EXTRA.get(name, [])
    for o, n in edits:
        if s.count(o) != 1:
            print("MUTANT DID NOT APPLY:", name, repr(o[:60])); sys.exit(2)
        s = s.replace(o, n)
    open(p, "w").write(s)
    r = subprocess.run([BAZEL, "build", "//mail:cascabel_mail"], cwd=MOD, capture_output=True, text=True)
    out = r.stdout + r.stderr
    goals = [l.strip() for l in out.splitlines() if l.strip().startswith("goal ")]
    errs = [l.strip() for l in out.splitlines() if l.startswith("error")]
    refused = r.returncode != 0
    results.append((name, refused, (goals or errs or [""])[0][:200]))
    print(("REFUSED  " if refused else "ACCEPTED ") + name)
    for g in (goals or errs)[:2]:
        print("    " + g[:240])
shutil.rmtree(MOD + "/mail", ignore_errors=True)
print("MUTANTS " + json.dumps({"planted": len(results), "refused": sum(1 for r in results if r[1]),
                              "names": [r[0] for r in results if r[1]]}))
sys.exit(0 if all(r[1] for r in results) else 1)
