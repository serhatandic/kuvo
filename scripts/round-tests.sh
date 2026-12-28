#!/bin/bash
# Sourced by the Mac runner after it defines mac_fixtures and conf. Keep
# test binaries under the normal Cargo wrappers and report each failure.
crate() {
  local c=$1 F
  F=; grep -q '^agent-runtime-fixture' "box/crates/$c/Cargo.toml" && F="--features agent-runtime-fixture"
  KUVO_HEAVY_LIMIT=3h scripts/cargo-box.sh test -p "$c" $F --tests --no-fail-fast > "$D/rust-$c.out" 2>&1
  echo "RUST $c exit=$? $(grep -E '^test result:' "$D/rust-$c.out" | awk '{p+=$4; f+=$6} END {print "passed="p+0" failed="f+0}')" >> "$S"
  grep -E '^test .* FAILED$' "$D/rust-$c.out" | sed "s/^/RUSTFAIL $c /" >> "$S"
  grep -oE "process didn.t exit successfully: .[^ ]*/deps/[a-z_]+" "$D/rust-$c.out" | sed -E "s#.*/deps/#RUSTFAIL $c ABORT #" >> "$S"  # a crashed test binary skips its later tests (12-13)
}
app() { [ "$APP" = 1 ] || return 0
  # One whole app suite at a time: each keeps 23 GB of test programs, two filled the disk and emptied the build cache (12-24).
  until mkdir "$W/app-suite.lock" 2>/dev/null; do kill -0 "$(cat "$W/app-suite.lock/pid" 2>/dev/null || echo 999999)" 2>/dev/null || { sleep 2; rm -rf "$W/app-suite.lock"; continue; }; sleep 20; done
  echo $$ > "$W/app-suite.lock/pid"
  (cd gpui && KUVO_HEAVY_LIMIT=3h ../scripts/cargo-locked.sh test ${APPT:--p kuvo -p kuvo_box -p kuvo_ui --tests} --no-fail-fast) > "$D/app.out" 2>&1
  echo "APP exit=$? $(grep -E '^test result:' "$D/app.out" | awk '{p+=$4; f+=$6} END {print "passed="p+0" failed="f+0}')" >> "$S"
  grep -oE "process didn.t exit successfully: .[^ ]*/deps/[a-z_]+" "$D/app.out" | sed -E "s#.*/deps/#APPFAIL ABORT #" >> "$S"  # a crashed test binary skips its later tests (12-13)
  grep -E '^test .* FAILED$' "$D/app.out" | sed 's/^/APPFAIL /' >> "$S"; rm -rf "$W/app-suite.lock"; }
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
rust_jobs | xargs -n 1 -P 2 bash scripts/round-tests.sh --rust-job
status=$?
wait "$helper_pid"
[ "$status" = 0 ] || { echo "RUST jobs failed" >> "$S"; exit 1; }
echo "LANES rust+app $((SECONDS - t0))s" >> "$S"
[ -e "$W/conf-on-boat" ] && { echo "CONF on Boat" >> "$S"; echo DONE >> "$S"; exit 0; }  # 12-24: four builds at once make scenarios hit their time limits; main-full.sh runs them all
# In two streams, as the box lane has two slots (12-25): each a subshell, as conf sets variables per file.
streams=$(python3 -I "scripts/scenario-streams.py" "$W" "$N" $CO) || { echo "CONF order failed" >> "$S"; exit 1; }
C0=${streams%|*}; C1=${streams#*|}
FIXTURE= HELPER= LINK=
mac_fixtures || exit 1
t1=$SECONDS; (CO=$C0; conf) & (CO=$C1; conf) & wait; echo "LANES conformance $((SECONDS - t1))s" >> "$S"
[ "$(git rev-parse HEAD)" = "$H" ] && echo "DONE" >> "$S" || { echo "DONE but main moved" >> "$S"; exit 1; }
