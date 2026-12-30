#!/bin/sh
# A later successful test binary can push all failures out of Cargo's tail.
set -eu
report=$({
    for target in one two; do
        echo "     Running tests/$target.rs"
        echo "test $target::case ... FAILED"
        echo "failures:"
        echo "---- $target::case stdout ----"
        echo "unrelated output"
        echo "thread '$target::case' panicked at tests/$target.rs:3:5:"
        echo "assertion failed"
        echo "  left: $target"
        echo " right: expected"
        echo "stack backtrace:"
        echo "unrelated frame"
        echo "test result: FAILED. 0 passed; 1 failed"
    done
    awk 'BEGIN { for (i = 0; i < 30; i++) print "test later ... ok" }'
} | awk -f "$(dirname "$0")/rust-failures.awk")
for target in one two; do
    printf '%s\n' "$report" | grep -Fq "test $target::case ... FAILED"
    printf '%s\n' "$report" | grep -Fq "tests/$target.rs:3:5"
    printf '%s\n' "$report" | grep -Fq "left: $target"
done
case $report in *unrelated*|*later*) exit 1 ;; esac
