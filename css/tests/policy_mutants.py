#!/usr/bin/env python3
"""Test-only mutants of the resource policy (css/src/policy.rt, link.rt).

The main pass of `resource_policy` has no contract that would refuse these bugs (that needs a
model of CSS tokenization), so planted.json cannot hold them; instead each is applied to the
source in place, the css binaries are rebuilt unproved, and `css_check` must fail. The source
is restored after each one (try/finally). Exit status 1 if any mutant is not caught.

    CASCABEL_AGENT_OUT=$CASCABEL_SCRATCH/... python3 css/tests/policy_mutants.py
"""
import subprocess, sys, os
root = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
out = os.path.join(os.environ.get("CASCABEL_AGENT_OUT", os.path.join(root, "build", "agent")), "policy-mutants")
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
res = []
for name, f, old, new in M:
    p = os.path.join(root, f)
    src = open(p).read()
    if src.count(old) != 1:
        res.append((name, "STALE")); continue
    open(p, "w").write(src.replace(old, new))
    try:
        b = subprocess.run([root + "/tools/agent/build", root + "/css"], env=dict(os.environ, CASCABEL_AGENT_OUT=out), capture_output=True, text=True)
        if b.returncode != 0:
            res.append((name, "does not compile")); continue
        r = subprocess.run([out + "/css_check"], capture_output=True, text=True)
        fails = [l for l in r.stdout.splitlines() if l.startswith("FAIL")]
        res.append((name, "caught (%d failed checks)" % len(fails) if r.returncode != 0 else "NOT CAUGHT"))
    finally:
        open(p, "w").write(src)
for n, r in res:
    print(f"{n:32s} {r}")
missed = [n for n, r in res if r in ("NOT CAUGHT", "STALE")]
print(f"policy mutants: {len(res) - len(missed)} of {len(res)} caught")
sys.exit(1 if missed else 0)
