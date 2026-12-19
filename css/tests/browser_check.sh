#!/usr/bin/env bash
# Two checks in headless Chromium (run after `tools/agent/build css`):
#  1. The linked page applies declared classes from the served file: css_browser_page writes
#     index.html and the stylesheet as AssetBundle::serve answers its fingerprinted URL; a
#     static server on 127.0.0.1:${PORT:-4817} serves them; the computed styles of the elements
#     whose class attributes came from handles must be the ones examples/app.css gives.
#  2. A differential of the scanner against the browser's own CSS parser: for every input of
#     `css_check --dump-corpus` (the corpus and 3000 token fuzz inputs), every name the scanner
#     finds must be a class in the selector (outside parentheses) of a style rule the browser
#     parsed at the top level or in @media/@supports/@layer/@container.
#  3. A differential of the resource policy against the browser's own fetching: every input of
#     `css_check --dump-policy` (the policy corpus and 3000 token-fuzz inputs) that the policy
#     accepts is applied, one at a time, as a <style> to elements it can style (with text in
#     its font) on a page served with `Content-Security-Policy: default-src 'self'`. Any
#     attempt to load a resource from another origin (`http://localhost:PORT/...` is another
#     origin than the page's `http://127.0.0.1:PORT`; `data:` is not 'self') is a CSP
#     violation; there must be none, and no request may reach the server under another Host.
#     Same-origin requests must happen (the fetching works), and the refused off-origin corpus
#     cases, applied afterwards as controls, must cause violations (the detection works).
#   css/tests/browser_check.sh
# CHROME, CHROME_LIBS as in client/runtime/test/two_tabs.sh. OUT: scratch dir (never /tmp).
set -euo pipefail
here=$(cd "$(dirname "$0")/../.." && pwd)
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/rec-css/browser}
bin=${BIN:-${CASCABEL_AGENT_OUT:-$here/build/agent}}
port=${PORT:-4817}
case "$out" in /tmp/*) echo "OUT must not be under /tmp" >&2; exit 2 ;; esac
rm -rf "$out/site" "$out/profile"
mkdir -p "$out/site"
CHROME=${CHROME:-$(ls -d "$HOME"/.cache/ms-playwright/chromium_headless_shell-*/*/chrome-headless-shell | tail -1)}
CHROME_LIBS=${CHROME_LIBS:-$(ls -d ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/*/chrome-libs/root/usr/lib/x86_64-linux-gnu 2>/dev/null | head -1 || true)}
[ -n "$CHROME_LIBS" ] && export LD_LIBRARY_PATH="$CHROME_LIBS${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

"$bin/css_browser_page" "$out/site" > "$out/page.txt"
"$bin/css_check" --dump-corpus > "$out/corpus.txt"
"$bin/css_check" --dump-policy > "$out/policy.txt"
python3 - "$out" <<'PY'
import json, sys
out = sys.argv[1]
cases = []
for line in open(out + '/corpus.txt'):
    _, kind, hexs, names = line.split()
    css = '' if hexs == '-' else bytes.fromhex(hexs).decode('utf-8', 'replace')
    cases.append([kind, css, [] if names == '-' else names.split(',')])
js = r"""
function strip(sel) { let d = 0, o = ''; for (const ch of sel) { if (ch === '(') d++; else if (ch === ')') { if (d) d--; } else if (!d) o += ch; } return o; }
function browserClasses(text) {
  const sh = new CSSStyleSheet(); sh.replaceSync(text); const set = new Set();
  const walk = rs => { for (const r of rs) {
    if (r instanceof CSSStyleRule) { for (const m of strip(r.selectorText).matchAll(/\.([a-z][a-z0-9_-]*)(?![A-Za-z0-9_\\\-\u0080-\uffff])/g)) set.add(m[1]); }
    else if (r instanceof CSSMediaRule || r instanceof CSSSupportsRule || r instanceof CSSLayerBlockRule || r instanceof CSSContainerRule) walk(r.cssRules);
  } };
  walk(sh.cssRules); return set;
}
let total = 0, names = 0, bad = 0; const report = [];
for (const [kind, css, found] of cases) {
  total++; const b = browserClasses(css);
  for (const n of found) { names++; if (!b.has(n)) { bad++; if (report.length < 12) report.push(kind + ' ' + JSON.stringify(css) + ' -> ' + n); } }
}
const frame = document.getElementById('page');
frame.onload = () => {
  const d = frame.contentDocument, st = id => getComputedStyle(d.getElementById(id));
  const on = st('on'), off = st('off'), title = st('title');
  const linked = d.querySelector('link[rel=stylesheet]').sheet !== null;
  const applied = on.backgroundColor === 'rgb(0, 128, 0)' && on.display === 'flex'
    && off.backgroundColor === 'rgba(0, 0, 0, 0)' && off.display === 'flex' && title.fontWeight === '700';
  document.getElementById('out').textContent = 'RESULT linked=' + linked + ' applied=' + applied
    + ' on.display=' + on.display + ' on.bg=' + on.backgroundColor + ' off.bg=' + off.backgroundColor + ' title.weight=' + title.fontWeight
    + ' cases=' + total + ' names=' + names + ' not_in_browser=' + bad + ' END ' + report.join(' | ');
};
frame.src = 'index.html';
"""
open(out + '/site/check.html', 'w').write('<!DOCTYPE html><html><body><pre id="out"></pre><iframe id="page" style="width:1000px;height:300px"></iframe><script>const cases = '
    + json.dumps(cases) + ';' + js + '</script></body></html>')
PY
python3 - "$out" "$port" <<'PY'
import json, sys
out, port = sys.argv[1], sys.argv[2]
accepted, controls = [], []
for line in open(out + '/policy.txt'):
    _, kind, hexs, code = line.split()
    css = '' if hexs == '-' else bytes.fromhex(hexs).decode('utf-8', 'replace').replace('PORT', port)
    if code == 'ok':
        accepted.append(css)
    elif code == 'off_origin_resource' and kind == 'corpus':
        controls.append(css)
js = r"""
const box = document.getElementById('box');
let phase = 'accepted', current = '', bad = [], controlHits = 0;
document.addEventListener('securitypolicyviolation', e => {
  if (phase === 'accepted') { if (bad.length < 12) bad.push(e.blockedURI + ' <- ' + JSON.stringify(current)); bad.count = (bad.count || 0) + 1; }
  else controlHits++;
});
const wait = ms => new Promise(r => setTimeout(r, ms));
async function apply(css) {
  current = css; const st = document.createElement('style'); st.textContent = css;
  document.head.appendChild(st); void box.offsetWidth; await wait(30); st.remove();
}
(async () => {
  for (const css of accepted) await apply(css);
  await wait(300);
  phase = 'controls';
  for (const css of controls) await apply(css);
  await wait(300);
  document.getElementById('out').textContent = 'POLICY accepted=' + accepted.length + ' violations=' + (bad.count || 0)
    + ' controls=' + controls.length + ' control_violations=' + controlHits + ' END ' + bad.join(' | ');
})();
"""
page = ('<!DOCTYPE html><html><head><meta charset="utf-8"></head><body><pre id="out"></pre>'
        '<div id="box" class="app_x" style="font-family:f,x;width:300px;height:60px;display:block">Text '
        '<span class="app_x">x</span></div><script>const accepted = ' + json.dumps(accepted)
        + '; const controls = ' + json.dumps(controls) + ';' + js + '</script></body></html>')
open(out + '/site/policy.html', 'w').write(page)
PY
# A static server that logs each request's Host header too, and sends a CSP for policy.html.
python3 - "$port" "$out/site" "$out/hosts.log" > "$out/server.log" 2>&1 <<'PY' &
import functools, http.server, sys
port, root, hosts = int(sys.argv[1]), sys.argv[2], open(sys.argv[3], 'a', buffering=1)
class H(http.server.SimpleHTTPRequestHandler):
    def end_headers(self):
        if self.path.startswith('/policy.html'):
            self.send_header('Content-Security-Policy',
                "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'")
        super().end_headers()
    def log_message(self, fmt, *args):
        hosts.write('%s %s\n' % (self.headers.get('Host', '-'), self.path))
        sys.stderr.write('%s - - [%s] %s\n' % (self.address_string(), self.log_date_time_string(), fmt % args))
http.server.ThreadingHTTPServer(('127.0.0.1', port), functools.partial(H, directory=root)).serve_forever()
PY
server=$!
trap 'kill $server 2>/dev/null || true' EXIT
for _ in $(seq 50); do curl -sf "http://127.0.0.1:$port/index.html" > /dev/null && break; sleep 0.1; done
line=$(timeout 60 "$CHROME" --headless --no-sandbox --disable-gpu --user-data-dir="$out/profile" \
    --virtual-time-budget=5000 --dump-dom "http://127.0.0.1:$port/check.html" 2>/dev/null | grep -o 'RESULT[^<]*' | head -1)
echo "browser: $("$CHROME" --version 2>/dev/null): ${line#RESULT }"
grep -q 'GET /assets/app-[0-9a-f]\{16\}\.css HTTP/1.[01]" 200' "$out/server.log" ||
    { echo "FAIL: the fingerprinted stylesheet was not fetched" >&2; cat "$out/server.log" >&2; exit 1; }
case "$line" in *"linked=true applied=true "*" not_in_browser=0 "*) ;; *) echo "FAIL" >&2; exit 1 ;; esac
: > "$out/hosts.log"
pline=$(timeout 600 "$CHROME" --headless --no-sandbox --disable-gpu --user-data-dir="$out/profile" \
    --virtual-time-budget=900000 --dump-dom "http://127.0.0.1:$port/policy.html" 2>/dev/null | grep -o 'POLICY[^<]*' | head -1)
same=$(grep -c "^127.0.0.1:$port /" "$out/hosts.log" || true)
other=$(grep -vc "^127.0.0.1:$port /" "$out/hosts.log" || true)
echo "policy: ${pline#POLICY } same_origin_requests=$same other_host_requests=$other"
case "$pline" in *" violations=0 controls="*) ;; *) echo "FAIL: an accepted stylesheet made the browser try another origin" >&2; exit 1 ;; esac
case "$pline" in *" control_violations=0 "*|"") echo "FAIL: the controls caused no violation (the detection does not work)" >&2; exit 1 ;; esac
[ "$other" = 0 ] || { echo "FAIL: a request reached the server under another Host" >&2; grep -v "^127.0.0.1:$port /" "$out/hosts.log" >&2; exit 1; }
[ "$same" -gt 1 ] || { echo "FAIL: no same-origin resource was requested (the fetching does not work)" >&2; exit 1; }
echo "browser check: passed"
