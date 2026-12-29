#!/usr/bin/env python3
"""Test-only mutants of the resource policy (css/src/policy.rt, link.rt).

The main pass of `resource_policy` has no contract that would refuse these bugs (that needs a
model of CSS tokenization), so planted.json cannot hold them; instead each is applied to a copy
of the crate (and of the crates it needs), css_check is rebuilt unproved from the copy, and it must
print a failed check. The checkout itself is only read. The unchanged copy is built first and last and must pass:
without that, a failure says nothing about a mutant. Exit status 0 only if every mutant is caught; one
that does not compile is not.

    CASCABEL_AGENT_OUT=$CASCABEL_SCRATCH/... python3 css/tests/policy_mutants.py

The copy is policy-mutants/copy in that folder. While it exists, another run there stops with 2; a killed run leaves it.
"""
import os, subprocess, sys
root = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
sys.path.insert(0, os.path.join(root, "tools/evidence"))
sys.dont_write_bytecode = True   # nothing of ours in the checkout
from planted import OwnCopy, same_sources
out = os.path.join(os.path.abspath(os.environ.get("CASCABEL_AGENT_OUT", os.path.join(root, "build", "agent"))), "policy-mutants")
if out.startswith("/tmp/"):
    sys.exit("CASCABEL_AGENT_OUT must not be under /tmp")
M = [
 ("no-import-refusal", "css/src/policy.rt", "    if bytes_equal(name, b\"import\") {\n        return Err(CssError::ImportRefused);\n    }\n", ""),
 ("no-namespace-refusal", "css/src/policy.rt", "    if bytes_equal(name, b\"namespace\") {\n        return Err(CssError::UnsupportedSyntax);\n    }\n", ""),
 ("import-case-sensitive", "css/src/policy.rt", "                push_capped(&mut name, ascii_lower(b), MAX_KEPT_NAME);\n                continue;", "                push_capped(&mut name, b, MAX_KEPT_NAME);\n                continue;"),
 ("url-raw-unchecked", "css/src/policy.rt", "            if b == 41 {\n                match target_verdict(target.as_slice()) {\n                    Ok(()) => {}\n                    Err(e) => return Err(e),\n                }\n                mode = NORMAL;\n            } else if is_space(b) {", "            if b == 41 {\n                mode = NORMAL;\n            } else if is_space(b) {"),
 ("url-string-unchecked", "css/src/policy.rt", "            if b == quote {\n                match target_verdict(target.as_slice()) {\n                    Ok(()) => {}\n                    Err(e) => return Err(e),\n                }\n                mode = if", "            if b == quote {\n                mode = if"),
 ("resource-strings-inert", "css/src/policy.rt", "            if top == F_RES {\n                mode = RES_STR;", "            if false {\n                mode = RES_STR;"),
 ("escaped-function-allowed", "css/src/policy.rt", "                if run_escaped {\n                    return Err(CssError::UnsupportedSyntax);\n                }\n                if bytes_equal(name.as_slice(), b\"url\")", "                if bytes_equal(name.as_slice(), b\"url\")"),
 ("escaped-at-keyword-allowed", "css/src/policy.rt", "            if i < css.len() && css[i] == 92 {\n                return Err(CssError::UnsupportedSyntax);\n            }\n", ""),
 ("hex-escape-no-space", "css/src/policy.rt", "                if is_space(b) {\n                    if b == 13 {\n                        esc = 4;\n                    }\n                    continue;\n                }", "                if false {\n                    continue;\n                }"),
 ("bad-string-accepted", "css/src/policy.rt", "            } else if b == quote {\n                mode = NORMAL;\n            } else if is_newline(b) {\n                return Err(CssError::UnsupportedSyntax);\n            }", "            } else if b == quote {\n                mode = NORMAL;\n            }"),
 ("unterminated-accepted", "css/src/policy.rt", "    if mode != NORMAL {\n        // An unterminated comment, string or `url(`.\n        return Err(CssError::UnsupportedSyntax);\n    }", ""),
 ("nested-function-in-resource", "css/src/policy.rt", "                } else if top == F_RES {\n                    return Err(CssError::UnsupportedSyntax);\n                } else {", "                } else {"),
 ("no-bom-skip", "css/src/policy.rt", "        i = 3;\n", ""),
 ("utf16-accepted", "css/src/policy.rt", "    if css.len() >= 2 && ((css[0] == 254 && css[1] == 255) || (css[0] == 255 && css[1] == 254)) {\n        return Err(CssError::UnsupportedSyntax);\n    }\n", ""),
 ("comment-inside-url", "css/src/policy.rt", "            } else if b == 34 || b == 39 || b == 40 || b == 92 {\n                return Err(CssError::UnsupportedSyntax);", "            } else if b == 34 || b == 39 || b == 40 || b == 92 || b == 42 {\n                mode = NORMAL;"),
 ("no-image-set", "css/src/policy.rt", " || bytes_equal(n, b\"image-set\")", ""),
 ("no-vendor-image-set", "css/src/policy.rt", " || ends_with(n, b\"-image-set\")", ""),
 ("expression-allowed", "css/src/policy.rt", "bytes_equal(name.as_slice(), b\"expression\") || top == F_TYPE", "top == F_TYPE"),
 ("finalize-skips-policy", "css/src/link.rt", "        let policy = match resource_policy(css) {\n            Ok(p) => p,\n            Err(e) => return Err(refuse(e)),\n        };\n", "        let policy = match resource_policy(b\"\") {\n            Ok(p) => p,\n            Err(e) => return Err(refuse(e)),\n        };\n"),
]


def fails_check(copy):
    """None if css_check, built from COPY, passes, else what went wrong: "caught ..." only if it printed a failed check."""
    program = os.path.join(out, "css_check")
    if os.path.lexists(program):
        os.unlink(program)   # never that of an earlier mutant
    b = subprocess.run([os.path.join(root, "tools/agent/build"), os.path.join(copy.path, "css"), "--only", "css_check"],
                       env=dict(os.environ, CASCABEL_AGENT_OUT=out, PYTHONDONTWRITEBYTECODE="1"), capture_output=True, text=True, errors="replace")
    copy.check()   # it was built from what this run made
    if b.returncode != 0 or not os.path.isfile(program):
        return "NOT TESTED (does not compile)", b.stdout + b.stderr
    r = subprocess.run([program], capture_output=True, text=True, errors="replace")
    if r.returncode == 0:
        return None, r.stdout
    fails = [l for l in r.stdout.splitlines() if l.startswith("FAIL")]
    return "caught (%d failed checks)" % len(fails) if fails else "NOT TESTED (css_check: exit %d without a failed check)" % r.returncode, r.stdout + r.stderr


def fill(copy):
    copy.fill(root, ignore=("build", "target", ".tmp", "*.log"), only=("build.sh", "tools", "core", "crypto", "assets", "css"))


def unchanged(copy, when):
    fill(copy)
    why, said = fails_check(copy)
    same_sources()   # each copy is of the same checkout
    if why:
        sys.exit("%s\nERROR: the unchanged source fails %s the mutants, so nothing is known about them: %s" % (said[-2000:], when, why))


os.makedirs(out, exist_ok=True)
copy = OwnCopy(os.path.join(out, "copy"))
unchanged(copy, "before")
res = []
for name, f, old, new in M:
    fill(copy)
    with open(os.path.join(copy.path, f), encoding="utf-8") as fh:
        src = fh.read()
    if src.count(old) != 1:
        res.append((name, "STALE")); continue
    copy.write(f, src.replace(old, new))
    res.append((name, fails_check(copy)[0] or "NOT CAUGHT"))
unchanged(copy, "after")
for n, r in res:
    print(f"{n:32s} {r}")
caught = [n for n, r in res if r.startswith("caught")]
print(f"policy mutants: {len(caught)} of {len(res)} caught")
sys.exit(0 if res and len(caught) == len(res) else 1)
