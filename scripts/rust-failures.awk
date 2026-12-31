# Run on one cargo test --no-fail-fast log before the job is removed.
# Show each failing test, without dumping its captured output or backtrace.
/^[[:space:]]*Running / { target = $0; lines = 0; next }
/^test .* \.\.\. FAILED$/ {
    if (target != "") { print target; target = "" }
    print
    next
}
/^---- .* stdout ----$/ { name = $0; lines = 0; next }
/^failures:|^test result:/ { name = ""; lines = 0; next }
name != "" && (/^thread .* panicked at / || /^Error: /) {
    print name
    name = ""
    lines = 5
}
lines && (/^$/ || /^stack backtrace:/ || /^note: /) { lines = 0 }
lines { print substr($0, 1, 400); lines-- }
