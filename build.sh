#!/usr/bin/env bash
# Builds every crate and every binary with real Rattle, `rattle build --unproved`
# (no Bazel, no proofs; the type checker still runs, so linearity and the dialect
# rules are enforced, but contract text is only layout-checked: see
# RATTLE-FINDINGS.md). Run 2026-12-18 with build/rattle and build/stage2/rattle.
#
#   ./build.sh [BINARY...]            default: every binary below
#   OUT=/some/scratch/dir ./build.sh
#
# RATTLE           the compiler (default: build/rattle of the checkout if it exists,
#                  else build/stage2/rattle)
# RATTLE_CHECKOUT  the checkout's `rattle` folder (default ${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle})
# RATTLE_LIBRARY   its `library` folder (default $RATTLE_CHECKOUT/library)
# OUT              where to write (default ./build); never inside the Rattle checkout
# RATTLE_FLAGS     extra flags for every final `build`, e.g. "--threads 8" or "-O3"
# REUSE            1 (default): build each library crate ONCE into $OUT/crates (the std
#                  crates only when the compiler or library changed, recorded in
#                  $OUT/crates/std.stamp), then link every binary against those .rti
#                  files. 0: every binary is one `rattle build` with every crate from
#                  source (the shape the per-crate scripts use).
#
# Reuse follows Rattle's bazel/rules.bzl (_compile): per crate, `interface` writes
# NAME.rti + NAME.rtc, `bodies` writes NAME.rtb + NAME.rtg, and `object` writes the
# NAME.rts that `rattle build` links when it is given NAME=.../NAME.rti. Standard
# library crates ship optimized (-O3 objects), as Bazel does; Cascabel's crates get
# dev objects. With -O3 in RATTLE_FLAGS, `build` reads the .rtb files instead.
#
# Binaries: core_check json_selfcheck ws_check authz_check config_check concurrency_check json_demo json_bench hello expr_self_check
#           js_self_check gen_traces stopwatch server_check forms_check board
#           wasm_check wasm_run wasm_spec_self_check     (client/wasm_spec)
#           wasm_self_check gen_wtraces interp_diff      (client/wasm)
#           shim_self_check stopwatch_wasm               (client/shim, examples/stopwatch_wasm)
#           and LIBRARY_BINARIES below: each library's self-check and USAGE example
#           (crypto observe civil money jobs mail fetch files ratelimit lists admin flash richtext testkit css)
#
# WITH_TLS=1       also build the binaries that link rustls (tls/scripts/build.sh: hello_tls,
#                  tls_self_check, tls_client); skipped with a note when cargo or the crates
#                  are missing. Off by default: `rattle build` alone cannot join foreign code.
# CASCABEL_DB      the cascabel-db checkout (default: db/ in this repository):
#                  db_schema, db_query, db_sqlite, db_runtime, for cascabel_forms and board
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
if [ -z "${RATTLE:-}" ]; then
    if [ -x "$checkout/build/rattle" ]; then RATTLE=$checkout/build/rattle; else RATTLE=$checkout/build/stage2/rattle; fi
fi
[ -x "$RATTLE" ] || { echo "no Rattle compiler at $RATTLE (set RATTLE)" >&2; exit 2; }
lib=${RATTLE_LIBRARY:-$checkout/library}
# The persistence crates (schema, query, sqlite, runtime), in db/.
db=${CASCABEL_DB:-$here/db}
out=${OUT:-$here/build}
reuse=${REUSE:-1}
mkdir -p "$out"
LIBRARY_CRATES=core,os,access,heap,global,alloc,std
echo "== compiler: $RATTLE"
echo "$RATTLE" > "$out/rattle.path"   # for check-with-rattle.sh

# Every crate: NAME ROOT DIRECT-DEPENDENCY... A dependency comes before its users.
CRATES=(
    "core $lib/core/src/lib.rt"
    "os $lib/os/src/lib.rt core"
    "access $lib/access/src/lib.rt core os"
    "heap $lib/heap/src/lib.rt core access os"
    "global $lib/global/src/lib.rt core"
    "alloc $lib/alloc/src/lib.rt core global"
    "std $lib/std/src/lib.rt core access alloc global heap os"
    "cascabel_core $here/core/src/lib.rt core std"
    "cascabel_json $here/json/src/lib.rt core std"
    "cascabel_ws $here/ws/src/lib.rt core std"
    "cascabel_authz $here/authz/src/lib.rt core std"
    "cascabel_concurrency $here/concurrency/src/lib.rt core std"
    "cascabel_config $here/config/src/lib.rs core std cascabel_authz"
    "client_expr $here/client/expr/src/lib.rt core std cascabel_core"
    "cascabel_crypto $here/crypto/src/lib.rt core std"
    "cascabel_flash $here/flash/src/lib.rt core std cascabel_core cascabel_crypto"
    "cascabel_richtext $here/richtext/src/lib.rt core std cascabel_core"
    "cascabel_accounts $here/accounts/src/lib.rt core std cascabel_crypto"
    "cascabel_csrf $here/server/csrf/src/lib.rt core std cascabel_core cascabel_crypto"
    "shed_media_type $here/media_type/src/lib.rt core std"
    "cascabel $here/server/src/lib.rs core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type"
    "cascabel_routes $here/link/routes/src/lib.rt core std"
    "cascabel_link $here/link/routes/web/src/lib.rs core std cascabel cascabel_routes"
    "cascabel_dispatch $here/runtime/dispatch/src/lib.rs core std cascabel_concurrency cascabel"
    "client_js $here/client/js/src/lib.rt core std cascabel_core client_expr"
    "client_runtime $here/client/runtime/src/lib.rs core std cascabel_core cascabel_json cascabel client_expr client_js"
    "db_schema $db/schema/src/lib.rt core std"
    "db_query $db/query/src/lib.rt core std db_schema"
    "db_sqlite $db/sqlite/src/lib.rs core std db_schema db_query"
    "db_runtime $db/runtime/src/lib.rs core std db_schema db_query"
    "db_postgres_wire $db/postgres/src/lib.rt core std db_schema db_query cascabel_crypto"
    "db_postgres $db/postgres/shell/src/lib.rs core std db_schema db_query cascabel_crypto db_postgres_wire"
    "cascabel_scope_rule $here/scope/rule/src/lib.rt core std db_schema db_query"
    "cascabel_command $here/scope/command/src/lib.rs core std cascabel_authz db_schema db_query db_runtime cascabel_scope_rule"
    "cascabel_delivery $here/link/commands/src/lib.rs core std cascabel_authz db_schema db_query db_runtime cascabel_command"
    "cascabel_forms $here/forms/src/lib.rt core std cascabel_core client_expr cascabel db_schema"
    "cascabel_scope $here/scope/src/lib.rs core std cascabel_authz cascabel db_schema db_query db_runtime cascabel_scope_rule"
    # Libraries (each folder's crates.txt; docs/libraries.md)
    "cascabel_crypto_shell $here/crypto/shell/src/lib.rs core std cascabel_crypto cascabel_json"
    "cascabel_fernet $here/crypto/fernet/src/lib.rt core std cascabel_crypto"
    "cascabel_fernet_shell $here/crypto/fernet/shell/src/lib.rs core std cascabel_crypto cascabel_fernet"
    "cascabel_observe $here/observe/src/lib.rt core std cascabel_json cascabel_authz"
    "cascabel_observe_shell $here/observe/shell/src/lib.rs core std cascabel_json cascabel_authz cascabel_observe"
    "cascabel_civil $here/civil/src/lib.rt core std"
    "cascabel_civil_tz $here/civil/tz/src/lib.rt core std cascabel_civil"
    "cascabel_civil_shell $here/civil/shell/src/lib.rs core std cascabel_json cascabel_civil cascabel_civil_tz"
    "cascabel_money $here/money/src/lib.rt core std"
    "cascabel_money_decl $here/money/decl/src/lib.rs core std cascabel_money cascabel_json db_schema"
    "cascabel_jobs $here/jobs/src/lib.rt core std"
    "cascabel_jobs_worker $here/jobs/worker/src/lib.rs core std cascabel_jobs cascabel_json cascabel_observe db_schema db_query db_runtime"
    "cascabel_delivery_jobs $here/link/commands/jobs/src/lib.rs core std cascabel_delivery cascabel_jobs_worker db_query db_runtime"
    "cascabel_mail $here/mail/src/lib.rt core std cascabel_core"
    "cascabel_mailer $here/mail/mailer/src/lib.rs core std cascabel_json cascabel_mail cascabel_observe"
    "cascabel_mail_queue $here/mail/queue/src/lib.rs core std cascabel_mail cascabel_mailer cascabel_jobs cascabel_jobs_worker"
    "cascabel_fetch $here/fetch/src/lib.rt core std cascabel_core"
    "cascabel_webhook $here/fetch/webhook/src/lib.rt core std cascabel_core cascabel_authz"
    "cascabel_fetch_shell $here/fetch/shell/src/lib.rs core std cascabel_core cascabel_json cascabel_authz cascabel_fetch cascabel_webhook cascabel_observe"
    "cascabel_fetch_queue $here/fetch/queue/src/lib.rs core std cascabel_fetch cascabel_webhook cascabel_fetch_shell cascabel_jobs cascabel_jobs_worker"
    "cascabel_oauth $here/oauth/src/lib.rt core std cascabel_core cascabel_json cascabel_crypto cascabel_fetch"
    "cascabel_oauth_shell $here/oauth/shell/src/lib.rs core std cascabel_core cascabel_json cascabel_crypto cascabel_fetch cascabel_fetch_shell cascabel_observe cascabel_oauth"
    "cascabel_files $here/files/src/lib.rt core std cascabel_authz cascabel_ws"
    "cascabel_files_store $here/files/store/src/lib.rs core std cascabel_authz cascabel_files cascabel_json cascabel_scope db_schema db_query db_runtime"
    "cascabel_http_body $here/http/body/src/lib.rt core std"
    "cascabel_http_stream $here/http/stream/src/lib.rt core std cascabel_core cascabel_http_body"
    "cascabel_http_stream_shell $here/http/stream/shell/src/lib.rs core std cascabel_core cascabel_http_body cascabel_http_stream"
    "cascabel_ratelimit $here/ratelimit/src/lib.rt core std"
    "cascabel_ratelimit_shell $here/ratelimit/shell/src/lib.rs core std cascabel_json cascabel_authz cascabel_ratelimit"
    "cascabel_lists $here/lists/src/lib.rt core std cascabel_authz db_schema db_query cascabel_money cascabel_civil"
    "cascabel_lists_web $here/lists/web/src/lib.rs core std cascabel_core cascabel_json cascabel cascabel_authz db_schema db_query cascabel_lists"
    "cascabel_pdf $here/pdf/src/lib.rt core std cascabel_civil"
    "cascabel_xlsx $here/xlsx/src/lib.rt core std cascabel_money cascabel_civil"
    "cascabel_xlsx_lists $here/xlsx/lists/src/lib.rs core std cascabel_core cascabel_json cascabel cascabel_authz db_schema db_query cascabel_lists cascabel_lists_web cascabel_xlsx"
    "cascabel_assets $here/assets/src/lib.rt core std cascabel_crypto"
    "cascabel_assets_shell $here/assets/shell/src/lib.rs core std cascabel_core cascabel_crypto cascabel cascabel_assets"
    "cascabel_css $here/css/src/lib.rt core std cascabel_crypto cascabel_assets"
    "cascabel_css_html $here/css/html/src/lib.rt core std cascabel_core cascabel_crypto cascabel_assets cascabel_css"
    "cascabel_admin $here/admin/src/lib.rt core std"
    "cascabel_admin_web $here/admin/web/src/lib.rs core std cascabel_core cascabel_json cascabel_authz cascabel db_schema db_query db_runtime cascabel_lists cascabel_lists_web cascabel_admin"
    "cascabel_accounts_shell $here/accounts/shell/src/lib.rs core std cascabel_accounts cascabel_crypto cascabel_authz cascabel_ratelimit cascabel_observe cascabel_mail cascabel_mailer cascabel_mail_queue cascabel_jobs cascabel_jobs_worker db_schema db_query db_runtime"
    "cascabel_mfa $here/mfa/src/lib.rt core std cascabel_crypto cascabel_ws cascabel_accounts"
    "cascabel_mfa_shell $here/mfa/shell/src/lib.rs core std cascabel_accounts cascabel_crypto cascabel_ratelimit cascabel_observe db_schema db_query db_runtime cascabel_mfa"
    "cascabel_testkit $here/testkit/src/lib.rt core std db_schema"
    "cascabel_testkit_shell $here/testkit/shell/src/lib.rs core std cascabel_core cascabel_json cascabel_authz client_expr cascabel db_schema cascabel_testkit"
    "wasm_spec $here/client/wasm_spec/src/lib.rs core std"
    "client_wasm $here/client/wasm/src/lib.rt core std cascabel_core client_expr"
    "client_shim $here/client/shim/src/lib.rs core std cascabel_core cascabel_json cascabel client_expr client_wasm"
)
STD_NAMES="core os access heap global alloc std"
declare -A ROOT DEPS CLOSURE
for line in "${CRATES[@]}"; do
    read -r name root deps <<< "$line"
    ROOT[$name]=$root
    DEPS[$name]=${deps:-}
    closure=""
    for d in ${deps:-}; do closure+=" $d ${CLOSURE[$d]}"; done
    CLOSURE[$name]=$(tr ' ' '\n' <<< "$closure" | awk 'NF && !seen[$0]++' | tr '\n' ' ')
done

# A binary: ROOT DIRECT-DEPENDENCY...
binary_line() {
    case $1 in
    core_check)      echo "$here/core/check/main.rs core std cascabel_core" ;;
    json_selfcheck)  echo "$here/json/tests/selfcheck.rs core std cascabel_json" ;;
    json_demo)       echo "$here/json/demo/main.rs core std cascabel_json" ;;
    json_bench)      echo "$here/json/bench/main.rs core std cascabel_json" ;;
    ws_check)        echo "$here/ws/tests/self_check.rs core std cascabel_ws" ;;
    authz_check)     echo "$here/authz/tests/self_check.rs core std cascabel_authz" ;;
    config_check)    echo "$here/config/tests/self_check.rs core std cascabel_authz cascabel_config" ;;
    concurrency_check) echo "$here/concurrency/tests/self_check.rs core std cascabel_concurrency" ;;
    hello)           echo "$here/examples/hello/src/main.rs core std cascabel_core cascabel" ;;
    expr_self_check) echo "$here/client/expr/tests/self_check.rs core std cascabel_core client_expr" ;;
    js_self_check)   echo "$here/client/js/proxy/self_check.rs core std cascabel_core client_expr client_js" ;;
    gen_traces)      echo "$here/client/js/tests/gen_traces.rs core std cascabel_core client_expr client_js" ;;
    stopwatch)       echo "$here/examples/stopwatch/src/main.rs core std cascabel_core cascabel client_expr client_runtime" ;;
    dispatch_check) echo "$here/runtime/dispatch/tests/main.rs core std cascabel cascabel_dispatch" ;;
    server_check)    echo "$here/server/check/main.rs core std cascabel_core cascabel_json client_expr cascabel" ;;
    forms_check)     echo "$here/forms/tests/forms_check.rs core std cascabel_core client_expr cascabel client_js db_schema cascabel_forms" ;;
    board)           echo "$here/examples/board/src/main.rs core std cascabel_core cascabel client_expr client_runtime client_shim db_schema db_query db_sqlite db_runtime cascabel_forms cascabel_authz cascabel_config cascabel_scope" ;;
    wasm_check)      echo "$here/client/wasm_spec/tools/wasm_check.rs core std wasm_spec" ;;
    wasm_run)        echo "$here/client/wasm_spec/tools/wasm_run.rs core std wasm_spec" ;;
    wasm_spec_self_check) echo "$here/client/wasm_spec/tests/self_check.rs core std wasm_spec" ;;
    wasm_self_check) echo "$here/client/wasm/tests/self_check.rs core std cascabel_core client_expr client_wasm" ;;
    gen_wtraces)     echo "$here/client/wasm/tests/gen_wtraces.rs core std cascabel_core client_expr client_wasm" ;;
    interp_diff)     echo "$here/client/wasm/tests/interp_diff.rs core std cascabel_core client_expr client_wasm wasm_spec" ;;
    shim_self_check) echo "$here/client/shim/tests/self_check.rs core std cascabel_core cascabel client_expr client_shim" ;;
    stopwatch_wasm)  echo "$here/examples/stopwatch_wasm/src/main.rs core std cascabel_core cascabel client_expr client_shim" ;;
    todo)            echo "$here/examples/todo/src/main.rs core std cascabel_core client_expr cascabel client_wasm client_shim db_schema db_query db_sqlite db_runtime cascabel_forms" ;;
    topics)          echo "$here/examples/topics/src/main.rs core std cascabel_core cascabel client_expr client_runtime client_shim" ;;
    json_number_check) echo "$here/server/check/json_number.rs core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type cascabel" ;;
    json_number_example) echo "$here/server/examples/json_number.rs core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type cascabel cascabel_money db_schema cascabel_money_decl" ;;
    # Libraries: self-checks and the example each USAGE.md quotes (each folder's crates.txt)
    crypto_check)      echo "$here/crypto/tests/self_check.rs core std cascabel_crypto cascabel_authz" ;;
    crypto_example)    echo "$here/crypto/examples/minimal.rs core std cascabel_crypto cascabel_crypto_shell" ;;
    fernet_check)      echo "$here/crypto/fernet/tests/self_check.rs core std cascabel_crypto cascabel_fernet" ;;
    fernet_example)    echo "$here/crypto/fernet/examples/migrate.rs core std cascabel_crypto cascabel_fernet cascabel_fernet_shell" ;;
    observe_check)     echo "$here/observe/tests/self_check.rs core std cascabel_json cascabel_authz cascabel_observe cascabel_observe_shell" ;;
    observe_example)   echo "$here/observe/examples/minimal.rs core std cascabel_json cascabel_authz cascabel_observe cascabel_observe_shell" ;;
    civil_check)       echo "$here/civil/tests/self_check.rs core std cascabel_json cascabel_civil cascabel_civil_tz cascabel_civil_shell" ;;
    civil_example)     echo "$here/civil/examples/meeting.rs core std cascabel_json cascabel_civil cascabel_civil_tz cascabel_civil_shell" ;;
    money_check)       echo "$here/money/tests/self_check.rs core std cascabel_money cascabel_money_decl cascabel_json db_schema" ;;
    money_invoice)     echo "$here/money/examples/invoice.rs core std cascabel_money cascabel_money_decl" ;;
    money_billing)     echo "$here/money/examples/billing.rs core std cascabel_money cascabel_money_decl cascabel_json db_schema" ;;
    jobs_check)        echo "$here/jobs/tests/self_check.rs core std cascabel_jobs" ;;
    jobs_worker_check) echo "$here/jobs/worker/tests/self_check.rs core std cascabel_jobs cascabel_jobs_worker cascabel_json cascabel_observe db_schema db_query db_runtime db_sqlite" ;;
    jobs_example)      echo "$here/jobs/examples/minimal.rs core std cascabel_jobs_worker db_schema db_query db_runtime db_sqlite" ;;
    mail_check)        echo "$here/mail/tests/self_check.rs core std cascabel_core cascabel_json cascabel_mail cascabel_mailer" ;;
    mail_invite)       echo "$here/mail/examples/invite.rs core std cascabel_mail cascabel_mailer" ;;
    mail_queue_check)  echo "$here/mail/tests/queue_check.rs core std cascabel_mail cascabel_mailer cascabel_mail_queue cascabel_jobs cascabel_jobs_worker cascabel_observe db_schema db_query db_runtime db_sqlite" ;;
    mail_test_sink_check) echo "$here/mail/tests/test_sink_check.rs core std cascabel_core cascabel_mail cascabel_mailer cascabel_mail_queue cascabel_jobs cascabel_jobs_worker db_schema db_query db_runtime db_sqlite" ;;
    mail_test_sink_example) echo "$here/mail/examples/test_sink.rs core std cascabel_mail cascabel_mailer" ;;
    fetch_check)       echo "$here/fetch/tests/self_check.rs core std cascabel_core cascabel_json cascabel_authz cascabel_fetch cascabel_webhook cascabel_fetch_shell" ;;
    fetch_example)     echo "$here/fetch/examples/minimal.rs core std cascabel_core cascabel_json cascabel_authz cascabel_fetch cascabel_webhook cascabel_fetch_shell" ;;
    fetch_queue_check) echo "$here/fetch/tests/queue_check.rs core std cascabel_fetch cascabel_webhook cascabel_fetch_shell cascabel_fetch_queue cascabel_authz cascabel_jobs cascabel_jobs_worker cascabel_observe db_schema db_query db_runtime db_sqlite" ;;
    files_check)       echo "$here/files/tests/self_check.rs core std cascabel_files" ;;
    files_store_check) echo "$here/files/store/tests/store_check.rs core std cascabel_authz cascabel_files cascabel_files_store cascabel_json db_schema db_query db_runtime db_sqlite" ;;
    files_example)     echo "$here/files/examples/receipts/main.rs core std cascabel_authz cascabel_files cascabel_files_store db_schema db_query db_runtime db_sqlite" ;;
    ratelimit_check)   echo "$here/ratelimit/tests/self_check.rs core std cascabel_ratelimit cascabel_ratelimit_shell" ;;
    ratelimit_usage)   echo "$here/ratelimit/examples/usage.rs core std cascabel_ratelimit cascabel_ratelimit_shell" ;;
    lists_check)       echo "$here/lists/tests/self_check.rs core std cascabel_core cascabel_json cascabel_authz db_schema db_query db_sqlite cascabel_lists cascabel_lists_web" ;;
    lists_columns_check) echo "$here/lists/tests/columns_check.rs core std cascabel_core cascabel_json cascabel_authz db_schema db_query db_sqlite cascabel_lists cascabel_lists_web cascabel_money cascabel_civil" ;;
    lists_example)     echo "$here/lists/examples/notes.rs core std cascabel_core cascabel cascabel_authz db_schema db_query db_sqlite cascabel_lists cascabel_lists_web" ;;
    lists_report)      echo "$here/lists/examples/report.rs core std cascabel_core cascabel cascabel_authz db_schema db_query db_sqlite cascabel_lists cascabel_lists_web" ;;
    pdf_check)         echo "$here/pdf/tests/self_check.rs core std cascabel_civil cascabel_pdf" ;;
    pdf_invoice)       echo "$here/pdf/examples/invoice.rs core std cascabel_civil cascabel_pdf" ;;
    xlsx_check)        echo "$here/xlsx/tests/self_check.rs core std cascabel_money cascabel_civil cascabel_xlsx" ;;
    css_check)         echo "$here/css/tests/self_check.rs core std cascabel_crypto cascabel_assets cascabel_css" ;;
    css_example)       echo "$here/css/examples/minimal.rs core std cascabel_core cascabel_crypto cascabel cascabel_assets cascabel_assets_shell cascabel_css cascabel_css_html" ;;
    css_browser_page)  echo "$here/css/examples/browser_page.rs core std cascabel_core cascabel_crypto cascabel cascabel_assets cascabel_assets_shell cascabel_css cascabel_css_html" ;;
    xlsx_lists_check)  echo "$here/xlsx/lists/tests/self_check.rs core std cascabel_core cascabel_json cascabel cascabel_authz db_schema db_query db_sqlite cascabel_lists cascabel_lists_web cascabel_xlsx cascabel_xlsx_lists" ;;
    xlsx_example)      echo "$here/xlsx/examples/export.rs core std cascabel_money cascabel_civil cascabel_xlsx" ;;
    oauth_check)       echo "$here/oauth/tests/self_check.rs core std cascabel_core cascabel_json cascabel_crypto cascabel_fetch cascabel_fetch_shell cascabel_observe cascabel_oauth cascabel_oauth_shell" ;;
    oauth_example)     echo "$here/oauth/examples/minimal.rs core std cascabel_core cascabel_json cascabel_crypto cascabel_fetch cascabel_fetch_shell cascabel_observe cascabel_oauth cascabel_oauth_shell" ;;
    pg_check)          echo "$here/db/postgres/tests/self_check.rs core std db_schema db_query db_sqlite db_runtime cascabel_crypto db_postgres_wire db_postgres" ;;
    pg_example)        echo "$here/db/postgres/examples/minimal.rs core std db_schema db_query db_runtime db_postgres" ;;
    admin_check)       echo "$here/admin/tests/self_check.rs core std cascabel_admin" ;;
    backoffice)        echo "$here/admin/examples/backoffice/src/main.rs core std cascabel_core cascabel_json cascabel_authz cascabel db_schema db_query db_sqlite db_runtime cascabel_config cascabel_lists cascabel_lists_web cascabel_admin cascabel_admin_web" ;;
    flash_check)       echo "$here/flash/tests/self_check.rs core std cascabel_core cascabel_crypto cascabel_flash" ;;
    flash_example)     echo "$here/flash/examples/minimal.rs core std cascabel_core cascabel_crypto cascabel_flash" ;;
    richtext_check)    echo "$here/richtext/tests/self_check.rs core std cascabel_core cascabel_richtext" ;;
    richtext_example)  echo "$here/richtext/examples/minimal.rs core std cascabel_core cascabel_richtext" ;;
    richtext_render)   echo "$here/richtext/tools/render.rs core std cascabel_core cascabel_richtext" ;;
    accounts_check)    echo "$here/accounts/tests/self_check.rs core std cascabel_crypto cascabel_accounts" ;;
    accounts_flows_check) echo "$here/accounts/tests/flows_check.rs core std cascabel_accounts cascabel_accounts_shell cascabel_crypto cascabel_observe cascabel_mailer cascabel_mail_queue cascabel_jobs cascabel_jobs_worker db_schema db_query db_runtime db_sqlite" ;;
    accounts_example_memory) echo "$here/accounts/examples/flows_memory.rs core std cascabel_accounts_shell cascabel_crypto cascabel_mailer cascabel_mail_queue cascabel_jobs_worker db_schema db_query db_runtime db_sqlite" ;;
    accounts_minimal)  echo "$here/accounts/examples/minimal.rs core std cascabel_accounts_shell cascabel_crypto cascabel_mail_queue cascabel_jobs_worker db_schema db_query db_runtime db_sqlite" ;;
    mfa_check)         echo "$here/mfa/tests/self_check.rs core std cascabel_crypto cascabel_accounts cascabel_mfa" ;;
    mfa_shell_check)   echo "$here/mfa/tests/shell_check.rs core std cascabel_accounts cascabel_crypto cascabel_mfa cascabel_mfa_shell db_schema db_query db_runtime db_sqlite" ;;
    mfa_example)       echo "$here/mfa/examples/end_to_end.rs core std cascabel_accounts cascabel_crypto cascabel_mfa cascabel_mfa_shell db_schema db_query db_runtime db_sqlite" ;;
    mfa_minimal)       echo "$here/mfa/examples/minimal.rs core std cascabel_accounts cascabel_crypto cascabel_mfa cascabel_mfa_shell db_schema db_query db_runtime db_sqlite" ;;
    testkit_check)     echo "$here/testkit/tests/self_check.rs core std cascabel_core cascabel_json cascabel_authz client_expr cascabel db_schema cascabel_testkit cascabel_testkit_shell" ;;
    http_body_check)   echo "$here/http/body/tests/self_check.rs core std cascabel_http_body" ;;
    http_body_backpressure) echo "$here/http/body/tests/backpressure.rs core std cascabel_core cascabel cascabel_http_body" ;;
    http_stream_check) echo "$here/http/stream/tests/self_check.rs core std cascabel_core cascabel_http_body cascabel_http_stream" ;;
    http_stream_loopback) echo "$here/http/stream/tests/loopback.rs core std cascabel_core cascabel_http_body cascabel_http_stream cascabel_http_stream_shell" ;;
    scope_rule_check)  echo "$here/scope/rule/tests/self_check.rs core std db_schema db_query cascabel_scope_rule" ;;
    testkit_minimal)   echo "$here/testkit/examples/minimal.rs core std cascabel_core cascabel_json cascabel_authz client_expr cascabel db_schema cascabel_testkit cascabel_testkit_shell" ;;
    *) return 1 ;;
    esac
}
ALL_BINARIES="core_check json_selfcheck ws_check authz_check config_check concurrency_check json_demo json_bench hello expr_self_check js_self_check gen_traces stopwatch server_check forms_check board"
ALL_BINARIES+=" wasm_check wasm_run wasm_spec_self_check wasm_self_check gen_wtraces interp_diff shim_self_check stopwatch_wasm todo topics json_number_check json_number_example"
# The libraries (docs/libraries.md); LIBRARY_BINARIES is also read by check-with-rattle.sh.
LIBRARY_BINARIES="crypto_check crypto_example fernet_check fernet_example observe_check observe_example civil_check civil_example money_check money_invoice money_billing jobs_check jobs_worker_check jobs_example mail_check mail_invite mail_queue_check mail_test_sink_check mail_test_sink_example fetch_check fetch_example fetch_queue_check files_check files_store_check files_example ratelimit_check ratelimit_usage lists_check lists_columns_check lists_example lists_report pdf_check pdf_invoice xlsx_check xlsx_lists_check xlsx_example css_check css_example css_browser_page oauth_check oauth_example pg_check pg_example admin_check backoffice flash_check flash_example richtext_check richtext_example accounts_check accounts_flows_check accounts_example_memory accounts_minimal mfa_check mfa_shell_check mfa_example mfa_minimal testkit_check testkit_minimal scope_rule_check"
ALL_BINARIES+=" $LIBRARY_BINARIES"
# Bounded body streaming (http/body, docs/streaming.md): self-check and the TCP backpressure loop (port 39281).
ALL_BINARIES+=" http_body_check http_body_backpressure"
# Chunked framing (http/stream; on no request path, docs/streaming.md §8): self-check and the test-only TCP loopback (port 39281).
ALL_BINARIES+=" http_stream_check http_stream_loopback"

# The crates that these direct dependencies need, in CRATES order.
needed() {
    local want=" " d line name
    for d in "$@"; do want+="$d ${CLOSURE[$d]} "; done
    for line in "${CRATES[@]}"; do
        name=${line%% *}
        if [[ $want == *" $name "* ]]; then echo "$name"; fi
    done
}

crates=$out/crates
# step_crate NAME: the interface, bodies and object steps for one crate.
step_crate() {
    local name=$1 d objects=()
    # Match build --unproved while reading source. The final build cannot add checks to a built crate.
    local front=(--lossy-casts "$name")
    [[ " $STD_NAMES " == *" $name "* ]] || front+=(--checks "$name")
    for d in ${DEPS[$name]}; do front+=(--interface "$crates/$d.rti" --codegen-interface "$crates/$d.rtc"); done
    local common=(--library-crates "$LIBRARY_CRATES" --crate-name "$name")
    "$RATTLE" interface "${common[@]}" --output "$crates/$name.rti" --codegen-output "$crates/$name.rtc" "${front[@]}" "${ROOT[$name]}"
    "$RATTLE" bodies "${common[@]}" --output "$crates/$name.rtb" --export-output "$crates/$name.rtg" "${front[@]}" "${ROOT[$name]}"
    if [[ " $STD_NAMES " == *" $name "* ]]; then
        for d in ${CLOSURE[$name]}; do objects+=("$crates/$d.rtb"); done
        "$RATTLE" object "${common[@]}" -O3 --output "$crates/$name.rts" "$crates/$name.rtb" "${objects[@]}"
    else
        for d in ${CLOSURE[$name]}; do objects+=("$crates/$d.rtg"); done
        "$RATTLE" object "${common[@]}" --output "$crates/$name.rts" "$crates/$name.rtb" "${objects[@]}"
    fi
}

targets=("$@")
[ ${#targets[@]} -gt 0 ] || read -r -a targets <<< "$ALL_BINARIES"
for t in "${targets[@]}"; do binary_line "$t" > /dev/null || { echo "unknown binary $t (known: $ALL_BINARIES)" >&2; exit 2; }; done

if [ "$reuse" = 1 ]; then
    mkdir -p "$crates"
    all_deps=()
    for t in "${targets[@]}"; do read -r _root deps <<< "$(binary_line "$t")"; all_deps+=($deps); done
    mapfile -t used < <(needed "${all_deps[@]}")
    stamp="$(stat -L -c '%s %Y' "$RATTLE") $RATTLE --lossy-casts $(find "$lib" -name '*.rt' -o -name '*.rs' | sort | xargs cat | cksum)"
    if [ "$(cat "$crates/std.stamp" 2>/dev/null)" != "$stamp" ]; then
        echo "== standard library crates (once per compiler and library): $STD_NAMES"
        rm -f "$crates/std.stamp"
        for name in $STD_NAMES; do step_crate "$name"; done
        echo "$stamp" > "$crates/std.stamp"
    fi
    for name in "${used[@]}"; do
        [[ " $STD_NAMES " == *" $name "* ]] && continue
        echo "== crate $name"
        step_crate "$name"
    done
fi

for t in "${targets[@]}"; do
    read -r root deps <<< "$(binary_line "$t")"
    mapfile -t below < <(needed $deps)
    args=()
    for name in "${below[@]}"; do
        if [ "$reuse" = 1 ]; then
            args+=("$name=$crates/$name.rti")
        else
            spec="$name=${ROOT[$name]}"
            for d in ${DEPS[$name]}; do spec+=",$d"; done
            args+=("$spec")
        fi
    done
    spec="$t=$root"
    for d in $deps; do spec+=",$d"; done
    echo "== rattle build --unproved $t"
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} \
        --crate-name "$t" --output "$out/$t" \
        --library-crates "$LIBRARY_CRATES" "${args[@]}" "$spec"
    echo "built $out/$t"
done

if [ "${WITH_TLS:-0}" = 1 ]; then
    echo "== tls (WITH_TLS=1): tls/scripts/build.sh"
    tls_status=0
    WITH_TLS=0 OUT=$out RATTLE=$RATTLE "$here/tls/scripts/build.sh" || tls_status=$?
    case $tls_status in
        0) ;;
        3) echo "tls: skipped (no cargo or crates)" ;;
        *) exit "$tls_status" ;;
    esac
fi
