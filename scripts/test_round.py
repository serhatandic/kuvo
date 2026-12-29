"""Drive the real round scripts in disposable Git checkouts with stand-in tools."""
import os
from pathlib import Path
import select
import shutil
import subprocess
import tempfile
import unittest


class Round(unittest.TestCase):
    def setUp(self):
        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        self.home = Path(home.name).resolve()
        self.root = self.home / "checkout"
        self.logs = self.home / "logs"
        self.logs.mkdir()
        self.env = dict(HOME=str(self.home), PATH=f"{self.home}:{os.environ['PATH']}", GIT_CONFIG_NOSYSTEM="1")
        (self.root / "scripts").mkdir(parents=True)
        (self.root / "box").mkdir()
        for name in ("test-round.sh", "round-build.py", "scenario-streams.py", "round-tests.sh", "check-test-waits.py"):
            shutil.copy(Path(__file__).with_name(name), self.root / "scripts")

        def program(path, body):
            path.write_text("#!/bin/sh\nset -eu\n" + body)
            path.chmod(0o700)

        for name in ("cargo", "rustc"):
            program(self.home / name, 'echo "${TOOL:-1}"')
        program(self.root / "scripts/build-built.sh", """
            echo routes >>"$HOME/builds"
            for path in protocol/vectors/routes/shapes/answers.json protocol/vectors/routes/features.json protocol/ROUTES.md; do
                mkdir -p "$(dirname "$path")"
                git rev-parse HEAD >"$path"
            done
        """)
        program(self.root / "scripts/cargo-box.sh", """
            if [ "$1" = test ]; then
                case "$3" in
                    empty) echo "test result: ok. 0 passed; 0 failed"; exit 0;;
                    crash)
                        echo 'error: test failed, to rerun pass `-p crash --test peers`'
                        echo '  process stopped by SIGABRT'
                        exit 101;;
                esac
                if [ -p "$HOME/started" ]; then
                    echo "$*" >>"$HOME/commands"
                    echo "$3" >"$HOME/started"
                    if [ "$3" = kuvo-box ]; then
                        read -r go <"$HOME/release"
                    elif [ "$3" = broken ]; then
                        echo "test a_real_failure ... FAILED"
                        echo "test result: FAILED. 0 passed; 1 failed"
                        exit 101
                    fi
                fi
                echo "test result: ok. 1 passed; 0 failed"
                exit 0
            fi
            echo "$*" >>"$HOME/builds"
            mkdir -p box/target/debug
            for name in kuvo-box kuvo-keeper kuvo-app-stand-in kuvo-updater-stand-in kuvo-starter; do
                file=box/target/debug/$name
                git rev-parse HEAD >"$file"
                chmod +x "$file"
                if [ -f "$HOME/interrupt" ]; then exit 17; fi
            done
        """)
        program(self.root / "scripts/cargo-locked.sh", """
            echo 'test result: ok. 2 passed; 0 failed'
            if [ -f "$HOME/app-crash" ]; then
                echo "process didn't exit successfully: /tmp/debug/deps/window_test-123abc (signal: 9)"
                exit 101
            fi
        """)
        program(self.root / "scripts/heavy.sh", """
            if [ -f "$HOME/helper-red" ]; then
                echo '✘ Test run with 1 test failed after 0.1 seconds.'
                exit 1
            fi
            echo '✔ Test run with 2 tests in 1 suite passed after 0.1 seconds.'
        """)
        (self.root / "gpui").mkdir()
        (self.root / "gpui/Cargo.toml").touch()
        self.runner = self.home / "run.sh"
        program(self.runner, """
            for path in protocol/vectors/routes/shapes/answers.json protocol/vectors/routes/features.json protocol/ROUTES.md box/target/debug/kuvo-box; do
                test "$(cat "$path")" = "$H"
            done
            echo "$H|$CR|$CO" >> "$HOME/ran"
            mac_fixtures() { return 0; }
            conf() {
                for name in $CO; do
                    case "$name" in
                        lost) exit 0;;
                        red) result="exit=1 pass 2 fail 1 cancelled 0 skipped 0 FAILED";;
                        none) result="exit=0 pass 0 fail 0 cancelled 0 skipped 1 NO_TESTS";;
                        short) result="exit=0";;
                        *) result="exit=0 pass 1 fail 0 cancelled 0 skipped 0 PASS";;
                    esac
                    echo "CONF $name $result" >> "$S"
                    if [ "$name" = twice ]; then echo "CONF $name $result" >> "$S"; fi
                done
                return "${STREAM_EXIT:-0}"
            }
            set +eu
            . scripts/round-tests.sh
        """)
        (self.root / ".gitignore").write_text("protocol/vectors/\nprotocol/ROUTES.md\nbox/target/\n")
        (self.root / "box/Cargo.toml").touch()
        folder = self.root / "protocol/conformance"
        folder.mkdir(parents=True)
        for case in ("x", "y", "settings-everywhere", "app-routes", "lost", "red", "none", "short", "twice"):
            (folder / f"{case}.test.mjs").touch()
        self.git("init", "-q")
        self.git("add", ".")
        self.head = self.commit()

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, env=self.env, text=True).strip()

    def commit(self):
        self.git("-c", "user.name=Tester", "-c", "user.email=test@example.invalid", "commit", "--allow-empty", "-qm", "test")
        return self.git("rev-parse", "HEAD")

    def build(self, kind, expected=0, **env):
        result = subprocess.run(["python3", "-I", "scripts/round-build.py", kind, self.head],
                                cwd=self.root, env=dict(self.env, **env), capture_output=True, text=True, timeout=15)
        self.assertEqual(result.returncode, expected, result.stderr)

    def run_round(self, *args, **env):
        return subprocess.Popen(["bash", "scripts/test-round.sh", self.logs, self.runner, *args],
                                cwd=self.root, env=dict(self.env, **env), stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, text=True)

    def test_pin_before_wait_and_union(self):
        self.build("routes", KUVO_HEAVY_PRIORITY="high")
        check = f"merged={self.head[:12]}\nbuilt=0\ncheck=0\ndone=1\n"
        (self.logs / "merge1.log").write_text(check)
        with self.run_round("1", "kuvo_engine other", "x", "2", "other", "y x", APP="1", HELPER_TESTS="1") as job:
            self.assertEqual(job.stdout.readline().strip(), f"head={self.head}")
            self.commit()
            (self.logs / "merge2.log").write_text(check)
            out = job.communicate(timeout=20)[0]
            self.assertEqual(job.returncode, 0, out)
        self.assertEqual((self.home / "ran").read_text(),
                         f"{self.head}|kuvo_engine other kuvo_store|x y settings-everywhere app-routes\n")
        self.assertEqual(len(self.git("worktree", "list").splitlines()), 1)
        self.assertEqual(len((self.home / "builds").read_text().splitlines()), 2)
        lines = (self.logs / "after-1/summary.log").read_text().splitlines()
        self.assertEqual(lines[-1], "DONE")
        self.assertIn("APP exit=0 passed=2 failed=0", lines)
        self.assertIn("HELPER exit=0 Test run with 2 tests in 1 suite passed after 0.1 seconds.", lines)
        self.assertCountEqual([line.split()[1] for line in lines if line.startswith("CONF ")],
                              ["x", "y", "settings-everywhere", "app-routes"])
        self.assertCountEqual([line.split()[1] for line in lines if line.startswith("RUST ")],
                              ["kuvo_engine", "other", "kuvo_store"])

    def test_short_crates_finish_while_the_box_runs_and_failures_still_count(self):
        crate = self.root / "box/crates/kuvo-box"
        crate.mkdir(parents=True)
        (crate / "Cargo.toml").write_text("agent-runtime-fixture = []\n")
        self.git("add", ".")
        head = self.commit()
        (self.logs / "merge7.log").write_text(f"merged={head}\nbuilt=0\ncheck=0\ndone=1\n")
        for name in ("started", "release"):
            os.mkfifo(self.home / name)
        with open(self.home / "started", "r+b", buffering=0) as started, \
                open(self.home / "release", "r+b", buffering=0) as release, \
                self.run_round("7", "broken kuvo-box last", "x") as job:
            active = []
            try:
                while len(active) < 4 and select.select([started], [], [], 5)[0]:
                    active.append(started.readline().decode().strip())
            finally:
                release.write(b"go\n")
                out = job.communicate(timeout=20)[0]
            self.assertNotEqual(job.returncode, 0, out)
        self.assertCountEqual(active, ["kuvo-box", "broken", "last", "kuvo_store"])
        self.assertIn("test -p kuvo-box --features agent-runtime-fixture --tests --no-fail-fast",
                      (self.home / "commands").read_text().splitlines())
        lines = (self.logs / "after-7/summary.log").read_text().splitlines()
        self.assertIn("RUST broken exit=101 passed=0 failed=1", lines)
        self.assertIn("RUSTFAIL broken test a_real_failure ... FAILED", lines)
        self.assertIn("CONF x exit=0 pass 1 fail 0 cancelled 0 skipped 0 PASS", lines)
        self.assertCountEqual([line.split()[1] for line in lines if line.startswith("RUST ")], active)
        self.assertLess(lines.index("RUST last exit=0 passed=1 failed=0"),
                        lines.index("RUST kuvo-box exit=0 passed=1 failed=0"))
        self.assertEqual(lines[-1], "DONE")

    def failed_round(self, crates, scenarios, **env):
        (self.logs / "merge8.log").write_text(f"merged={self.head}\nbuilt=0\ncheck=0\ndone=1\n")
        with self.run_round("8", crates, scenarios, **env) as job:
            out = job.communicate(timeout=15)[0]
            self.assertNotEqual(job.returncode, 0, out)
        lines = (self.logs / "after-8/summary.log").read_text().splitlines()
        self.assertRegex(lines[-2], r"^ROUND exit=[1-9]")
        self.assertEqual(lines[-1], "DONE")
        return lines

    def test_crash_names_the_binary_even_without_failed_assertions(self):
        lines = self.failed_round("crash", "x")
        self.assertIn("RUST crash exit=101 passed=0 failed=0", lines)
        self.assertIn("RUSTFAIL crash ABORT peers SIGABRT", lines)
        self.assertIn("RUST kuvo_store exit=0 passed=1 failed=0", lines)

    def test_zero_exit_without_tests_is_red(self):
        lines = self.failed_round("empty", "")
        self.assertIn("RUST empty exit=0 passed=0 failed=0 NO_TESTS", lines)
        self.assertIn("CONF none exit=0 pass 0 fail 0 cancelled 0 skipped 1 NO_TESTS",
                      self.failed_round("", "none"))

    def test_missing_workers_cannot_borrow_an_earlier_result(self):
        folder = self.logs / "after-8"
        folder.mkdir()
        (folder / "summary.log").write_text("RUST absent exit=0 passed=1 failed=0\n"
                                            "CONF lost exit=0 pass 1 fail 0 cancelled 0 skipped 0 PASS\nDONE\n")
        # Drop one crate and let one of the two scenario streams disappear silently.
        skip = self.home / "xargs"
        skip.write_text(f'#!/bin/sh\ngrep -v "^absent$" | {shutil.which("xargs")} "$@"\n')
        skip.chmod(0o700)
        lines = self.failed_round("absent", "lost x y")
        self.assertIn("MISSING RUST absent", lines)
        self.assertIn("MISSING CONF lost", lines)
        self.assertIn("MISSING CONF y", lines)
        self.assertIn("CONF x exit=0 pass 1 fail 0 cancelled 0 skipped 0 PASS", lines)

    def test_red_scenario_and_failed_stream_are_each_fatal(self):
        lines = self.failed_round("", "red x y")
        self.assertIn("CONF y exit=0 pass 1 fail 0 cancelled 0 skipped 0 PASS", lines)
        self.failed_round("", "x", STREAM_EXIT="9")

    def test_a_result_must_be_complete_and_appear_once(self):
        self.assertIn("CONF short exit=0", self.failed_round("", "short"))
        self.assertIn("DUPLICATE CONF twice", self.failed_round("", "twice"))

    def test_missing_files_do_not_prevent_the_other_checks(self):
        lines = self.failed_round("", "gone x also-gone")
        for name in ("gone", "also-gone"):
            self.assertIn(f"MISSING CONF {name}", lines)
        self.assertIn("CONF x exit=0 pass 1 fail 0 cancelled 0 skipped 0 PASS", lines)

    def test_app_crash_and_helper_failure_still_run_the_scenarios(self):
        (self.home / "app-crash").touch()
        lines = self.failed_round("", "x", APP="1")
        self.assertIn("APPFAIL ABORT window_test", lines)
        self.assertIn("CONF app-routes exit=0 pass 1 fail 0 cancelled 0 skipped 0 PASS", lines)
        (self.home / "helper-red").touch()
        lines = self.failed_round("", "y", HELPER_TESTS="1")
        self.assertTrue(any(line.startswith("HELPER exit=1 ") for line in lines))
        self.assertIn("CONF y exit=0 pass 1 fail 0 cancelled 0 skipped 0 PASS", lines)

    def test_round_rejects_new_unexplained_waits_before_building(self):
        scenario = self.root / "protocol/conformance/x.test.mjs"
        production = self.root / "box/watcher.rs"
        pause = "sleep" + "(interval)"
        scenario.write_text("await " + pause + "\n")
        scenario.with_name("kısa ara.test.mjs").write_text("await " + pause + "\n")
        production.write_text("fn schedule() { " + pause + "; }\n")
        self.git("add", ".")
        first = self.commit()
        scenario.write_text(scenario.read_text() + "await " + pause + " // Count two heartbeats.\n")
        production.write_text(production.read_text() + "#[cfg(test)]\nmod tests {\n    fn guess() { " + pause + "; }\n}\n")
        self.git("add", ".")
        second = self.commit()
        for n, commit, where in [("5", first, "x.test.mjs:1"), ("6", second, "watcher.rs:4")]:
            (self.logs / f"merge{n}.log").write_text(f"merged={commit}\nbuilt=0\ncheck=0\ndone=1\n")
            with self.run_round(n, "", "x") as job:
                out = job.communicate(timeout=15)[0]
                self.assertNotEqual(job.returncode, 0, out)
                self.assertIn(where, out)
                if commit == first:
                    self.assertIn("kısa ara.test.mjs:1", out)
                else:
                    self.assertNotIn("kısa ara.test.mjs:1", out)
                self.assertNotIn("watcher.rs:1", out)
                self.assertNotIn("x.test.mjs:2", out)
        self.assertFalse((self.home / "builds").exists())
        # Explained in a later commit, the merge can be tested there.
        for path in (scenario, scenario.with_name("kısa ara.test.mjs"), production):
            path.write_text(path.read_text().replace(pause, pause + " // Count a heartbeat.\n"))
        self.git("add", ".")
        third = self.commit()
        judged = lambda *commits: subprocess.run(["python3", "-I", "scripts/check-test-waits.py", *commits],
                                                 cwd=self.root, env=self.env, capture_output=True).returncode
        self.assertEqual((judged(first), judged(first, second), judged(first, third)), (1, 1, 0))

    def test_wrong_commit_and_failed_merge_never_start(self):
        other = self.commit()
        self.git("checkout", "-q", "--detach", self.head)
        for n, record in (("3", f"merged={other}\nbuilt=0\ncheck=0\ndone=1"), ("4", "merge=failed")):
            (self.logs / f"merge{n}.log").write_text(record + "\n")
            with self.run_round(n, "", "x") as job:
                job.communicate(timeout=15)
                self.assertNotEqual(job.returncode, 0)
        self.assertFalse((self.home / "ran").exists())

    def test_failed_build_and_changed_inputs(self):
        (self.home / "interrupt").touch()
        self.build("box", 17)
        (self.home / "interrupt").unlink()
        # A second caller arriving during compilation must get the same complete build.
        with subprocess.Popen(["python3", "-I", "scripts/round-build.py", "box", self.head],
                              cwd=self.root, env=self.env) as other:
            self.build("box")
            self.assertEqual(other.wait(timeout=15), 0)
        binary = self.root / "box/target/debug/kuvo-box"
        binary.write_text("consumer changed it")
        self.build("box")
        self.assertEqual(binary.read_text().strip(), self.head)
        saved = next((self.home / ".kuvo-code-build/test-rounds/box").glob("*/kuvo-box"))
        saved.write_text("bad cache entry")
        self.build("box")
        self.assertEqual(saved.read_text().strip(), self.head)
        self.build("fixture")
        self.build("box", TOOL="2")
        self.build("box", CARGO_PROFILE_DEV_DEBUG="1")
        self.build("box", CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS="-Copt-level=1")
        self.head = self.commit()
        self.build("box")
        self.assertEqual(len((self.home / "builds").read_text().splitlines()), 8)


if __name__ == "__main__":
    unittest.main()
