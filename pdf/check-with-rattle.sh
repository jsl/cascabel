#!/usr/bin/env bash
# Everything for pdf/: the unproved build with the real compiler, the self-check, the
# must-not-compile demos, the verified build (through the root verify.sh), the planted bugs and
# the contract tools (all by tools/agent/check, which writes status.json); then two steps of
# this crate's own:
#   - USAGE.md must quote examples/invoice.rs exactly (the example is built and run above);
#   - real outputs (the example's invoice and the self-check's files) are read back by
#     independent PDF readers (scripts/validate.py: pdfminer.six in strict mode and PDFium via
#     pypdfium2, plus a structural reading). A reader that is not installed is reported as
#     `not available`, never as a pass.
#
#   pdf/check-with-rattle.sh            everything (Markdown report)
#   FAST=1 pdf/check-with-rattle.sh     unproved build, self-check and demos only, then the two steps
#   CASCABEL_AGENT_OUT=$CASCABEL_SCRATCH/... ...    where builds and logs go (never /tmp)
#   PDF_PYTHON=...                      a Python with pdfminer.six and pypdfium2 (default python3;
#                                       a reader it lacks is reported as `not available`)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
out=${CASCABEL_AGENT_OUT:-$root/build/agent}
case "$out" in /tmp/*) echo "CASCABEL_AGENT_OUT must not be under /tmp" >&2; exit 2 ;; esac
export CASCABEL_AGENT_OUT=$out
if [ "${FAST:-0}" = 1 ]; then
    "$root/tools/agent/check" "$here" --fast --md "$@"
else
    "$root/tools/agent/check" "$here" --planted --write-status --md "$@"
fi

echo "== USAGE.md quotes examples/invoice.rs"
awk '/^```rust$/ {on=1; next} /^```$/ {on=0} on' "$here/USAGE.md" > "$out/pdf-usage-example.rs"
diff -u "$here/examples/invoice.rs" "$out/pdf-usage-example.rs" || { echo "FAIL: USAGE.md does not quote examples/invoice.rs" >&2; exit 1; }
echo "USAGE.md: quotes examples/invoice.rs exactly"

echo "== real outputs through independent readers"
"$out/pdf_invoice" "$out/pdf-invoice.pdf"
"$out/pdf_check" "$out" > /dev/null
py=${PDF_PYTHON:-python3}
if ! command -v "$py" > /dev/null; then
    echo "validators: not available (no $py); only the self-check's structural reading ran"
    exit 0
fi
log="$out/pdf-validate.log"
: > "$log"
"$py" -I "$here/scripts/validate.py" --meta "Title=Invoice 2026-0042" --meta "Author=Example Studio" \
    --meta "CreationDate=D:20261219120000Z" "$out/pdf-invoice.pdf" "Invoice 2026-0042" \
    "Billed to: Client Café S.A. — due 2027-01-18" "Total due: €40,000.00" "Page 1 of 2" "Page 2 of 2" | tee -a "$log"
"$py" -I "$here/scripts/validate.py" --meta "Title=Statement" --meta "Author=Ünïcode Äuthor" "$out/sample.pdf" "Statement (December)" "Line 7 \\ (paren) ç" "p. 4/4" | tee -a "$log"
"$py" -I "$here/scripts/validate.py" --blank "$out/blank.pdf" | tee -a "$log"
if grep -q "not available" "$log"; then
    echo "pdf check: passed, but not every independent reader was available (see above)"
else
    echo "pdf check: all passed"
fi
