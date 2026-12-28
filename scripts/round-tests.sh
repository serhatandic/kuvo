#!/bin/bash
# Sourced by the Mac runner after it defines mac_fixtures and conf. Keep
# test binaries under the normal Cargo wrappers and report each failure.
rust_result() {
  # cargo-tests.mjs prints the rerun target immediately before a signal.
  # Plain Cargo prints the executable in its own crash diagnostic.
  awk -v job="$1" -v rc="$2" '
    BEGIN { fail = job; sub(/^RUST /, "RUSTFAIL ", fail); sub(/^APP$/, "APPFAIL", fail) }
    /^test result:/ { passed += $4; failed += $6 }
    /^test .* FAILED$/ { details = details fail " " $0 "\n" }
    /^error: test failed, to rerun pass / {
      target = $NF; sub(/`$/, "", target)
      if (target == "--lib") target = $(NF-1)
    }
    /^ +process stopped by / { details = details fail " ABORT " target " " $NF "\n" }
    /process didn.t exit successfully: .*\/deps\// {
      sub(/^.*\/deps\//, ""); sub(/-[0-9a-f]+.*/, "")
      details = details fail " ABORT " $0 "\n"
    }
    END {
      printf "%s exit=%d passed=%d failed=%d%s\n", job, rc, passed, failed, (!rc && !passed && !failed ? " NO_TESTS" : "")
      printf "%s", details
    }' "$3" >> "$S"
}
crate() {
  local c=$1 F
  F=; grep -q '^agent-runtime-fixture' "box/crates/$c/Cargo.toml" && F="--features agent-runtime-fixture"
  KUVO_HEAVY_LIMIT=3h scripts/cargo-box.sh test -p "$c" $F --tests --no-fail-fast > "$D/rust-$c.out" 2>&1
  rust_result "RUST $c" "$?" "$D/rust-$c.out"
}
app() { [ "$APP" = 1 ] || return 0
  # One whole app suite at a time: each keeps 23 GB of test programs, two filled the disk and emptied the build cache (12-24).
  until mkdir "$W/app-suite.lock" 2>/dev/null; do kill -0 "$(cat "$W/app-suite.lock/pid" 2>/dev/null || echo 999999)" 2>/dev/null || { sleep 2; rm -rf "$W/app-suite.lock"; continue; }; sleep 20; done
  echo $$ > "$W/app-suite.lock/pid"
  (cd gpui && KUVO_HEAVY_LIMIT=3h ../scripts/cargo-locked.sh test ${APPT:--p kuvo -p kuvo_box -p kuvo_ui --tests} --no-fail-fast) > "$D/app.out" 2>&1
  rust_result APP "$?" "$D/app.out"
  rm -rf "$W/app-suite.lock"; }
# Keep both run slots busy after either long job finishes. The Cargo wrappers
# serialize writers themselves and pin each test executable before releasing the writer.
if [ "${1:-}" = --rust-job ]; then
  if [ "$2" = @app ]; then app; else crate "$2"; fi
  exit $?
fi
rust_jobs() {
  [ "$APP" != 1 ] || echo @app
  case " $CR " in *" kuvo-box "*) echo kuvo-box ;; esac
  for c in $CR; do [ "$c" = kuvo-box ] || echo "$c"; done
}
# HELPER_TESTS=1: Kuvo Helper's own Swift tests (12-26: two stayed red unseen since a renaming, no round ran them).
helper_tests() { [ "${HELPER_TESTS:-}" = 1 ] || return 0
  scripts/heavy.sh mac-build sh -c 'cd mac/helper && swift test' > "$D/helper-tests.out" 2>&1
  echo "HELPER exit=$? $(grep -oE 'Test run with .*' "$D/helper-tests.out" | tail -1)" >> "$S"
  grep -E '^✘ Test .* failed' "$D/helper-tests.out" | sed 's/^/HELPERFAIL /' >> "$S"; }
# Conformance runs alone, after the Rust lanes: beside the app suite its timing tests failed under load (Serhat ok 12-13).
t0=$SECONDS
helper_tests & helper_pid=$!
status=0
if [ -n "$CR" ] || [ "${APP:-}" = 1 ]; then
  rust_jobs | xargs -n 1 -P 2 bash scripts/round-tests.sh --rust-job || status=$?
fi
wait "$helper_pid" || status=1
[ "$status" = 0 ] || echo "RUST or Helper worker failed" >> "$S"
echo "LANES rust+app $((SECONDS - t0))s" >> "$S"
[ -e "$W/conf-on-boat" ] && { echo "CONF on Boat" >> "$S"; exit "$status"; }  # 12-24: four builds at once make scenarios hit their time limits; main-full.sh runs them all
# In two streams, as the box lane has two slots (12-25): each a subshell, as conf sets variables per file.
streams=$(python3 -I "scripts/scenario-streams.py" "$W" "$N" $CO) || { echo "CONF order failed" >> "$S"; exit 1; }
C0=${streams%|*}; C1=${streams#*|}
FIXTURE= HELPER= LINK=
mac_fixtures || exit 1
t1=$SECONDS
(CO=$C0; conf) & first=$!
(CO=$C1; conf) & second=$!
for pid in "$first" "$second"; do
  wait "$pid" || { echo "CONF stream failed exit=$?" >> "$S"; status=1; }
done
echo "LANES conformance $((SECONDS - t1))s" >> "$S"
exit "$status"
