#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
SCOPED_JOBS=1 exec link/commands/check-with-rattle.sh
