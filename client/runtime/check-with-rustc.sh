#!/usr/bin/env bash
# A PROXY check, not a Rattle build. client_runtime is built together with the
# real cascabel_core, cascabel_json, cascabel, client_expr and client_js and the
# stopwatch example (../../examples/stopwatch) by the repo-wide script, which
# also runs runtime.js under Node: the §6.2 primitives against BigInt and the
# §9 differential test (the server evaluator's traces against the compiled
# islands, plus the hand-written traces in test/fixtures/). This wrapper only
# calls it. The browser test is test/browser.sh (run after this).
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/client-runtime ./check-with-rustc.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
OUT=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/client-runtime} exec "$here/../../check-with-rustc.sh"
