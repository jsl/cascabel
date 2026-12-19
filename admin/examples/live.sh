#!/usr/bin/env bash
# Live checks of the example back office over a real socket, with curl. Starts
# $OUT/backoffice (built by admin/check-with-rattle.sh, or by `tools/agent/check admin` into
# CASCABEL_AGENT_OUT) on a free port in PORTS (default "4950 5249"), signs in the three demo
# users, and checks: a member cannot see admin pages, another account's rows are 404 (the
# bytes of a missing row), create/edit/delete work, audit rows are written, a cross-site POST
# is refused, the list's keyset pages and CSV export work, a form with checked boxes is saved,
# deleting a referenced row is 409, headless Chromium submits the generated forms (skipped with
# SKIP_BROWSER=1 or when no Chromium is found), and no secret reaches a response or the
# server's log. Stops the server it started, by PID. Last line: "live: N checks, M failed".
set -uo pipefail
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-admin/check}
bin=$out/backoffice
[ -x "$bin" ] || { echo "no $bin: run admin/check-with-rattle.sh first" >&2; exit 2; }
work=$out/live-admin   # not $out/live: the root live-with-rattle.sh keeps its evidence there
rm -rf "$work"; mkdir -p "$work"
port=""
for p in $(seq ${PORTS:-4950 5249}); do
    if ! (exec 3<>/dev/tcp/127.0.0.1/$p) 2>/dev/null; then port=$p; break; fi
done
[ -n "$port" ] || { echo "no free port" >&2; exit 2; }
key=$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n')
cursor_key=$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n')
password="live password 1"
pwhex=$(printf '%s' "$password" | od -An -tx1 | tr -d ' \n')
SESSION_KEY=$key CURSOR_KEY=$cursor_key DEMO_PASSWORD=$pwhex DANGEROUSLY_INSECURE_COOKIES=true PORT=$port "$bin" > "$work/server.log" 2>&1 &
pid=$!
trap 'kill $pid 2>/dev/null; wait $pid 2>/dev/null' EXIT
base=http://127.0.0.1:$port
for _ in $(seq 1 50); do curl -s -o /dev/null "$base/login" && break; sleep 0.1; done

n=0; failed=0
check() {   # OK DESCRIPTION
    n=$((n + 1))
    if [ "$1" = 0 ]; then echo "ok   $2"; else echo "FAIL $2"; failed=$((failed + 1)); fi
}
status() {  # JAR METHOD PATH [ARGS...] -> status code; body in $work/body
    # A write carries the session's CSRF token, as the page's form and the client runtime do
    # (the router puts it in <meta name="cascabel-csrf"> of every session page).
    local jar=$1 method=$2 path=$3; shift 3
    local tok=(); [ "$method" != GET ] && [ -s "$work/$jar.token" ] && tok=(-H "X-Cascabel-Csrf: $(cat "$work/$jar.token")")
    curl -s -o "$work/body" -w '%{http_code}' -b "$work/$jar.jar" -X "$method" "${tok[@]}" "$@" "$base$path"
}
login() {
    curl -s -o /dev/null -c "$work/$1.jar" --data-urlencode "user=$1" --data-urlencode "password=$password" "$base/login"
    curl -s -b "$work/$1.jar" "$base/" | grep -o '<meta name="cascabel-csrf" content="[0-9a-f]*">' | sed 's/.*content="//; s/">$//' > "$work/$1.token"
}
login alice; login bob; login carol
touch "$work/none.jar"
s=$(status none GET /admin/project); check $([ "$s" = 303 ]; echo $?) "no session: GET /admin/project is 303 ($s)"
s=$(status bob GET /); check $([ "$s" = 200 ]; echo $?) "bob (member) sees the app's home ($s)"
for path in /admin/project /admin/task /admin/audit /admin/project/new; do
    s=$(status bob GET $path); check $([ "$s" = 403 ]; echo $?) "bob (member) GET $path: 403 ($s)"
done
s=$(status bob POST /admin/project/new --data 'name=Sneaky&status=active&budget=1&client_email='); check $([ "$s" = 403 ]; echo $?) "bob POST create: 403 ($s)"
s=$(status alice GET /admin/project); check $([ "$s" = 200 ]; echo $?) "alice GET /admin/project: 200 ($s)"
s=$(status alice POST /admin/project/new --data 'name=Apollo&status=active&budget=100&client_email=ann%40example.com')
check $([ "$s" = 303 ]; echo $?) "alice creates project 1: 303 ($s)"
s=$(status alice GET /admin/project/1); check $([ "$s" = 200 ] && grep -q 'Apollo' "$work/body"; echo $?) "alice sees project 1 ($s)"
s=$(status alice POST /admin/project/new --data 'name=&status=active&budget=1&client_email='); check $([ "$s" = 422 ] && grep -q too_short "$work/body"; echo $?) "invalid create: 422 too_short ($s)"
s=$(status alice POST /admin/project/1/edit --data 'name=Apollo&status=active&budget=250&client_email=ann%40example.com')
check $([ "$s" = 303 ]; echo $?) "alice edits project 1: 303 ($s)"
s=$(status carol GET /admin/project/999); cp "$work/body" "$work/missing"
s=$(status carol GET /admin/project/1); check $([ "$s" = 404 ] && cmp -s "$work/body" "$work/missing"; echo $?) "carol (account 2) GET project 1: 404, the bytes of a missing row ($s)"
s=$(status carol POST /admin/project/1/delete); check $([ "$s" = 404 ]; echo $?) "carol POST delete project 1: 404 ($s)"
check $([ "$(wc -c < "$work/alice.token")" = 65 ]; echo $?) "alice's session page carries a CSRF token (<meta name=cascabel-csrf>)"
s=$(curl -s -o "$work/body" -w '%{http_code}' -b "$work/alice.jar" -X POST -H "Origin: $base" "$base/admin/project/1/delete"); check $([ "$s" = 403 ]; echo $?) "same-origin POST delete without the CSRF token: 403 ($s)"
s=$(curl -s -o "$work/body" -w '%{http_code}' -b "$work/alice.jar" -X POST -H "Origin: $base" -H "X-Cascabel-Csrf: $(cat "$work/bob.token")" "$base/admin/project/1/delete"); check $([ "$s" = 403 ]; echo $?) "POST delete with another session's token: 403 ($s)"
s=$(status alice POST /admin/project/1/delete -H 'Origin: http://evil.example'); check $([ "$s" = 403 ]; echo $?) "cross-site POST delete: 403 ($s)"
s=$(status alice POST /admin/project/1/delete -H "Origin: $base"); check $([ "$s" = 303 ]; echo $?) "same-origin POST delete: 303 ($s)"
s=$(status alice GET /admin/project/1); check $([ "$s" = 404 ]; echo $?) "project 1 is gone: 404 ($s)"
s=$(status alice GET /admin/audit)
check $([ "$s" = 200 ] && grep -q '>create<' "$work/body" && grep -q '>update<' "$work/body" && grep -q '>delete<' "$work/body"; echo $?) "audit page: create, update, delete ($s)"
check $(! grep -q 'ann@example.com' "$work/body"; echo $?) "audit page: the personal email is not logged"
grep -qE '(budget(&quot;|"):(&quot;|")100).*(budget(&quot;|"):(&quot;|")250)' "$work/body"; check $? "audit page: budget before (100) and after (250)"
s=$(status carol GET /admin/audit); check $([ "$s" = 200 ] && ! grep -q '>update<' "$work/body"; echo $?) "carol's audit page holds nothing of account 1 ($s)"
s=$(status alice GET '/admin/project?sort=api_token'); check $([ "$s" = 400 ] && grep -q 'lists.query.malformed' "$work/body"; echo $?) "sort on a secret field: 400 lists.query.malformed ($s)"
for name in Mercury Venus Mars; do
    status alice POST /admin/project/new --data "name=$name&status=active&budget=3&client_email=x%40example.com" > /dev/null
done
s=$(status alice GET '/admin/project?size=2'); next=$(grep -o 'href="[^"]*" rel="next"' "$work/body" | sed 's/^href="//; s/" rel="next"$//; s/&amp;/\&/g')
check $([ "$s" = 200 ] && grep -q '>Mercury<' "$work/body" && [ -n "$next" ]; echo $?) "first page of 2 rows has a Next link ($s)"
s=$(status alice GET "$next"); check $([ "$s" = 200 ] && grep -q '>Mars<' "$work/body" && ! grep -q '>Mercury<' "$work/body"; echo $?) "the Next page holds the third row only ($s)"
s=$(status alice GET '/admin/project?after=00ff'); check $([ "$s" = 400 ] && grep -q 'lists.bad_cursor' "$work/body"; echo $?) "a forged cursor: 400 lists.bad_cursor ($s)"
s=$(curl -s -o "$work/export.csv" -D "$work/export.head" -w '%{http_code}' -b "$work/alice.jar" "$base/admin/project/export?sort=name")
check $([ "$s" = 200 ] && grep -qi '^content-type: text/csv' "$work/export.head" && head -1 "$work/export.csv" | grep -q '^id,name,status,budget' && [ "$(wc -l < "$work/export.csv")" = 4 ]; echo $?) "CSV export: text/csv, the listed columns, three rows ($s)"
check $(! grep -q 'example.com' "$work/export.csv"; echo $?) "CSV export: no unlisted personal value"
s=$(status bob GET /admin/project/export); check $([ "$s" = 403 ]; echo $?) "bob (member) may not export ($s)"
# The task create form, encoded as a browser encodes it with both boxes checked (one control
# per box, no hidden twin; an unticked box sends nothing): saved. A key twice: still refused.
s=$(status alice POST /admin/task/new --data 'title=Write&hours=0&done=true&note=&billable=true&priority=normal&project=&estimate=&flagged=')
check $([ "$s" = 303 ]; echo $?) "task form with two boxes checked, as a browser sends it: 303 ($s)"
s=$(status alice POST /admin/task/new --data 'title=Twin&hours=0&done=false&done=true&note=')
check $([ "$s" = 422 ] && grep -q duplicate "$work/body"; echo $?) "a key sent twice: 422 duplicate ($s)"
# Deleting a project a task refers to: 409 with the reason, and the project stays.
pid1=$(sed -n 2p "$work/export.csv" | cut -d, -f1)
s=$(status alice POST /admin/task/new --data "title=Linked&hours=0&note=&priority=normal&project=$pid1&estimate=&flagged=")
check $([ "$s" = 303 ]; echo $?) "a task referring to project $pid1: 303 ($s)"
s=$(status alice POST /admin/project/$pid1/delete -H "Origin: $base")
check $([ "$s" = 409 ] && grep -q still_referenced "$work/body"; echo $?) "delete a referenced project: 409 still_referenced, not 500 ($s)"
s=$(status alice GET /admin/project/$pid1); check $([ "$s" = 200 ]; echo $?) "the referenced project is still there ($s)"
s=$(status carol POST /admin/task/new --data "title=Theirs&project=$pid1")
check $([ "$s" = 422 ] && grep -q missing_ref "$work/body"; echo $?) "carol refers to account 1's project: 422 missing_ref, as for a missing row ($s)"
# A real browser (headless Chromium) submits the generated forms (browser_submit.js).
chrome=${CHROME:-$(ls -d "$HOME"/.cache/ms-playwright/chromium_headless_shell-1234/*/chrome-headless-shell 2>/dev/null | head -1)}
if [ -z "${CHROME_LIBS:-}" ] && ! ldconfig -p 2>/dev/null | grep -q libnss3; then
    CHROME_LIBS=$(ls -d ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/*/chrome-libs/root/usr/lib/x86_64-linux-gnu 2>/dev/null | head -1 || true)
fi
node=${NODE:-$(command -v node || true)}
if [ "${SKIP_BROWSER:-0}" = 1 ] || [ -z "$chrome" ] || [ ! -x "$node" ]; then
    echo "SKIPPED the headless-Chromium submit (SKIP_BROWSER=1, or no Chromium or Node found)"
else
    # CSRF is on by default (there is no strict mode to restart into): a form post from the
    # session without its token is refused before the browser flow below sends real forms.
    s=$(curl -s -o "$work/body" -w '%{http_code}' -b "$work/alice.jar" -X POST --data 'title=Unsubmitted' "$base/admin/task/new")
    check $([ "$s" = 403 ]; echo $?) "a create form posted without the session's token: 403 ($s)"
    ld=${LD_LIBRARY_PATH:-}
    [ -n "${CHROME_LIBS:-}" ] && ld="$CHROME_LIBS${ld:+:$ld}"
    LD_LIBRARY_PATH=$ld BASE=$base OUT=$work CHROME=$chrome LIVE_PASSWORD=$password "$node" "$(dirname "$0")/browser_submit.js" > "$work/browser.log" 2>&1
    sed 's/^/  /' "$work/browser.log"
    grep -q '^browser: [0-9]* checks, 0 failed$' "$work/browser.log"; check $? "headless Chromium: $(tail -1 "$work/browser.log")"
fi
check $(! grep -rq "$key" "$work"/body "$work"/missing "$work/server.log"; echo $?) "the session key is in no response and not in the log"
check $(! grep -rq "$cursor_key" "$work"/body "$work"/export.csv "$work/server.log"; echo $?) "the cursor key is in no response and not in the log"
check $(! grep -q "$pwhex" "$work/server.log"; echo $?) "the demo password is not in the log"
kill $pid; wait $pid 2>/dev/null; trap - EXIT
echo "live: $n checks, $failed failed (port $port)"
[ "$failed" = 0 ]
