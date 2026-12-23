# shellcheck shell=bash
# Sourced by check-with-rattle.sh after it defines build and OUT.
check_refusal() {
    local source_file="runtime/dispatch/broken/$1.rs" log="$OUT/$1.log" code=$2 expected
    if build "$source_file" >"$log" 2>&1; then
        echo "accepted $source_file" >&2
        return 1
    fi
    expected=$(sed -n 's|^// expect: ||p' "$source_file") || return 1
    # Match the literal header at the start of the message. Rattle may add advice.
    if ! awk -v text="$expected" -v code="$code" '
        /^error/ { errors++ }
        index($0, "error: " text) == 1 || index($0, "error[" code "]: " text) == 1 { message = $0 }
        $0 == "found 1 error" { summary++ }
        END {
            if (!length(text) || errors != 1 || !message || summary != 1) exit 1
            print message
        }
    ' "$log"; then
        echo "expected one $code error for $source_file" >&2
        cat "$log" >&2
        return 1
    fi
}
