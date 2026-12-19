#!/usr/bin/env bash
# Local evidence gate. Keep the required roots independent of the baseline contents.
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 -B -m unittest discover -s tools/evidence
python3 -B tools/evidence/check.py
for target in //examples/hello:hello //tls/verdict:tls_verdict \
              //link/routes/web:cascabel_link //link/commands/jobs:cascabel_delivery_jobs \
              //runtime/dispatch:cascabel_dispatch; do
    python3 -B tools/evidence/release.py "$target" \
        --baseline "tools/evidence/baselines/${target##*:}.json"
done
# Keep the stdout report out of the working tree. The application check
# verifies cleanliness before and after it launches the program.
python3 -B tools/evidence/application.py
