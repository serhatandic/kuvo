"""scripts/heavy.sh: jobs of different kinds can run together. Jobs in the same lane wait in
line for a slot, high-priority ones first. A busy Mac can hold a job back before it queues.
Each test has locks of its own (KUVO_HEAVY_DIR), and asks with KUVO_HEAVY_WAIT=0, which says what a
job would wait for instead of waiting."""
import atexit
import os
import pty
import select
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest
from contextlib import ExitStack, contextmanager
from pathlib import Path

HEAVY = str(Path(__file__).with_name("heavy.sh"))
CARGO_LOCKED = str(Path(__file__).with_name("cargo-locked.sh").resolve())
WAITS = 75


def clean_environment():
    """The environment of the run without what a job of heavy.sh leaves in it (a test run from inside
    one would otherwise see that job's turn and slot)."""
    # (And this copy runs, not the canonical one: KUVO_HEAVY_CANONICAL empty.)
    return dict({k: v for k, v in os.environ.items() if k not in ("KUVO_HEAVY_HELD", "KUVO_HEAVY_HOLDING", "KUVO_HEAVY_SLOT", "KUVO_HEAVY_BUILD_SUFFIX", "KUVO_HEAVY_WAIT", "KUVO_HEAVY_LIMIT", "KUVO_HEAVY_MEMORY", "KUVO_HEAVY_MEMORY_WAIT_FOR", "KUVO_HEAVY_PRIORITY", "KUVO_HEAVY_LOW", "KUVO_HEAVY_HANDED", "KUVO_HEAVY_STUCK_AFTER", "XCODE_XCCONFIG_FILE", "KUVO_XCODE_CACHE", "KUVO_XCODE_CACHE_SIZE", "KUVO_XCODE_CACHE_DIR", "KUVO_XCODE_CAS_PATH", "CI")}, KUVO_HEAVY_CANONICAL="")


# Prints what the priority of the process it runs in is: its nice value (macOS's jobs run at utility
# QoS at nice 20, elsewhere at nice 15), and on macOS whether it's in the background policy too
# (`taskpolicy -b`, getpriority's PRIO_DARWIN_PROCESS: 1), which its jobs no longer run under.
PRIORITY_PROBE = """import os, sys
background = 0
if sys.platform == "darwin":
    import ctypes
    background = ctypes.CDLL(None).getpriority(4, 0)
print(background, os.getpriority(os.PRIO_PROCESS, 0))
"""
UTILITY = ["-c", "utility", "-n", "20"]  # what a job asks `taskpolicy` and `nice` on macOS
PROBE = ["/bin/sh", "-c", 'exec "$0" -S -c "$1"', sys.executable, PRIORITY_PROBE]  # in a child of the job's shell


def is_low(printed):
    """Whether what the probe printed is a job's low priority."""
    background, nice = (int(value) for value in printed.strip().splitlines()[-1].split())
    return nice >= 15 or background == 1


def is_background(printed):
    """Whether what the probe printed is the background policy (only the efficiency cores)."""
    return printed.strip().splitlines()[-1].split()[0] == "1"


_STAND_IN = None


def without_background_priority(env):
    """`env` with a `taskpolicy` first on PATH that runs the command as it is (and, with FAKE_POLICY_LOG
    set, writes the option it was given there), and a `nice` that does too. Jobs run at low priority,
    which on a Mac under heavy load can take minutes for what a test starts in a second: the tests
    that aren't about the policy run the helper's jobs as they are, and the tests of it look at what
    `taskpolicy` and `nice` are asked, and, once, at the real policy. (Not nice either: a job at nice 20 that
    starts heavy.sh again, as tests of jobs inside jobs do, waited 30 seconds and more for the CPU on
    a busy Mac, and those tests failed now and then.)"""
    global _STAND_IN
    if _STAND_IN is None:
        _STAND_IN = tempfile.mkdtemp()
        atexit.register(shutil.rmtree, _STAND_IN, ignore_errors=True)
        path = os.path.join(_STAND_IN, "taskpolicy")
        with open(path, "w") as f:
            f.write('#!/bin/sh\nsaid=$1\ncase "$1" in -b) shift ;; -c) said="$1 $2"; shift 2 ;; esac\n[ -z "${FAKE_POLICY_LOG-}" ] || echo "$said" >> "$FAKE_POLICY_LOG"\nexec "$@"\n')
        os.chmod(path, 0o755)
        path = os.path.join(_STAND_IN, "nice")
        with open(path, "w") as f:
            f.write('#!/bin/sh\ncase "$1" in -n) said="$1 $2"; shift 2 ;; -n*) said="-n ${1#-n}"; shift ;; *) said= ;; esac\n[ -z "${FAKE_POLICY_LOG-}" ] || [ -z "$said" ] || echo "$said" >> "$FAKE_POLICY_LOG"\nexec "$@"\n')
        os.chmod(path, 0o755)
    return dict(env, PATH=_STAND_IN + os.pathsep + env["PATH"])


class Held:
    """A job that holds a lock until it's let go: started, it says it's running through a pipe,
    then waits on another."""

    def __init__(self, command, env):
        folder = tempfile.mkdtemp()
        self.running, self.go = os.path.join(folder, "running"), os.path.join(folder, "go")
        os.mkfifo(self.running)
        os.mkfifo(self.go)
        # What the job sees of its slot, said when it's running.
        script = f'echo "|${{KUVO_HEAVY_SLOT-}}|${{KUVO_HEAVY_BUILD_SUFFIX-}}" > "{self.running}"; read x < "{self.go}"'
        self.process = subprocess.Popen(command + ["/bin/sh", "-c", script], env=env)
        with open(self.running) as running:
            self.seen = running.read().strip()

    def let_go(self):
        with open(self.go, "w") as go:
            go.write("go\n")
        self.process.wait(timeout=30)


class HeavyTests(unittest.TestCase):
    def setUp(self):
        self.locks = tempfile.mkdtemp()
        # As from the 29th, when the old single lock is over (the day before, test_the_day_before).
        self.env = without_background_priority(dict(clean_environment(), KUVO_HEAVY_DIR=self.locks, KUVO_HEAVY_LOAD="1000", KUVO_HEAVY_MEMORY="0", KUVO_HEAVY_OLD_UNTIL="20000101", KUVO_XCODE_CACHE="0"))

        self.readings = Path(self.locks) / "readings"
        # Most tests exercise the two always available slots on a busy computer.
        self.readings.write_text("12 78 1 11")
        sysctl = Path(self.locks) / "sysctl"
        sysctl.write_text("""#!/bin/sh
case "$*" in
    "-n hw.ncpu kern.memorystatus_level kern.memorystatus_vm_pressure_level vm.loadavg")
        read -r cores free pressure load < "$KUVO_HEAVY_DIR/readings" || :
        echo "$cores"
        echo "$free"
        echo "$pressure"
        echo "{ $load 0 0 }" ;;
    *) exec /usr/sbin/sysctl "$@" ;;
esac
""")
        sysctl.chmod(0o755)
        self.env["PATH"] = self.locks + os.pathsep + self.env["PATH"]

    def run_heavy(self, kind, *command, **env):
        result = subprocess.run([HEAVY, kind, *command], env=dict(self.env, KUVO_HEAVY_WAIT="0", **env), capture_output=True, text=True, timeout=30)
        return result.returncode, result.stderr

    def test_orphaned_rust_worker_does_not_requeue(self):
        # The worker was started by lockf, but cancellation removed its parent before handoff.
        lock = Path(self.locks) / f"kuvo-code-heavy-rust-{os.getuid()}.lock"
        code, stderr = self.run_heavy("rust", "false", KUVO_HEAVY_HOLDING=f"{lock}:0")
        self.assertEqual(code, 143, stderr)
        self.assertFalse(lock.exists())

    def test_a_job_has_the_callers_stderr_and_nothing_more(self):
        # heavy.sh forks the job with stderr going nowhere, so a word from job control can't reach
        # it (bash's "child setpgid … Operation not permitted", under load), and gives the job its
        # own back as it starts: what the job says, the caller sees, and the fd that kept it isn't
        # handed on. (That word itself comes too rarely to test for here: 8 times in 900 jobs, six
        # at once, before; never after.)
        code, said = self.run_heavy("box", "/bin/sh", "-c", 'echo said >&2; if { true >&9; } 2>/dev/null; then echo "fd 9 open" >&2; fi; exit 3')
        self.assertEqual((code, said), (3, "said\n"))
        result = subprocess.run([HEAVY, "box", "/bin/sh", "-c", "echo out"], env=dict(self.env, KUVO_HEAVY_WAIT="0"), stderr=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True, timeout=30)
        self.assertEqual((result.returncode, result.stdout), (0, "out\n"))
        # A stderr that's closed doesn't stop it either.
        result = subprocess.run(["/bin/sh", "-c", f'"{HEAVY}" box /bin/sh -c "echo out" 2>&-'], env=dict(self.env, KUVO_HEAVY_WAIT="0"), capture_output=True, text=True, timeout=30)
        self.assertEqual((result.returncode, result.stdout), (0, "out\n"))

    def test_kinds_run_together_and_one_kind_queues(self):
        mac = Held([HEAVY, "mac"], self.env)
        try:
            self.assertEqual(self.run_heavy("rust", "true")[0], 0)
            self.assertEqual(self.run_heavy("box", "true")[0], 0)
            code, said = self.run_heavy("mac", "true")
            self.assertEqual(code, WAITS)
            self.assertIn("Another mac job is running", said)
        finally:
            mac.let_go()
        self.assertEqual(self.run_heavy("mac", "true")[0], 0)

    def test_box_refuses_cargo_before_waiting(self):
        message = "heavy.sh: the box lane doesn't run Cargo; run scripts/cargo-box.sh (or cargo-locked.sh) directly, it queues on its own lane.\n"
        for command in (
            ("cargo", "test"),
            ("scripts/cargo-box.sh", "test"),
            ("./scripts/cargo-locked.sh", "test"),
            ("/path/to/cargo-worktree.sh", "test"),
            ("sh", "-c", "cd box && ../scripts/cargo-box.sh test"),
            ("sh", "-lc", "cargo test"),
            ("sh", "-c", '"./scripts/cargo-box.sh" test'),
        ):
            with self.subTest(command=command):
                self.assertEqual(self.run_heavy("box", *command, KUVO_HEAVY_LOAD="-1"), (64, message))

    def test_box_allows_node_conformance_before_waiting(self):
        for args in (
            ("node", "--test", "protocol/conformance"),
            ("node", "--test", "--test-name-pattern=uses cargo to build", "protocol/conformance"),
            ("node", "--test", "--test-name-pattern", "cargo", "protocol/conformance"),
            ("node", "--test", "--test-name-pattern=path/to/cargo", "protocol/conformance"),
            ("sh", "-c", "node --test --test-name-pattern cargo protocol/conformance"),
            ("sh", "-c", "node --test --test-name-pattern='test | cargo test' protocol/conformance"),
        ):
            with self.subTest(args=args):
                code, said = self.run_heavy("box", *args, KUVO_HEAVY_LOAD="-1")
                self.assertEqual(code, WAITS, said)
                self.assertIn("The Mac is busy", said)

    def test_box_cargo_has_its_own_slot(self):
        desktop = Held([HEAVY, "rust"], self.env)
        try:
            self.assertEqual(self.run_heavy("rust-box", "true"), (0, ""))
            box = Held([HEAVY, "rust-box"], self.env)
            try:
                code, said = self.run_heavy("rust-box", "true")
                self.assertEqual(code, WAITS, said)
                self.assertIn("Another rust-box job is running", said)
            finally:
                box.let_go()
        finally:
            desktop.let_go()

    # How a lane's line goes, below, on mac: the one lane with a single slot for every caller
    # (box and mac-build have two).
    def test_a_second_job_of_a_kind_waits_for_the_first_and_runs_after_it(self):
        first = Held([HEAVY, "mac"], self.env)
        second = subprocess.Popen([HEAVY, "mac", "/bin/sh", "-c", "echo ran; exit 7"], env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        try:
            self.assertIn("Waiting for another mac job", second.stderr.readline())
            self.assertIsNone(second.poll(), "it ran beside the first")
        finally:
            first.let_go()
        out, _ = second.communicate(timeout=30)
        self.assertEqual((second.returncode, out), (7, "ran\n"))

    def queued(self, kind, command, cwd=None, expected_wait=None, helper=HEAVY, **env):
        """A job that waits in line: started, once it says it waits. Stopped with its session at the
        end of the test if it's still there."""
        job = subprocess.Popen([helper, kind, *command], cwd=cwd, env=dict(self.env, **env), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True)
        def stop():
            if job.poll() is None:
                os.killpg(job.pid, signal.SIGKILL)
            job.wait(timeout=30)
            job.stdout.close()
            job.stderr.close()
        self.addCleanup(stop)
        self.said_waiting(job, kind, expected_wait)
        return job

    def said_waiting(self, job, kind, expected_wait=None):
        self.assertTrue(select.select([job.stderr], [], [], 30)[0], "it said nothing")
        self.assertRegex(job.stderr.readline(), expected_wait or f"Waiting for another {kind} job")

    def queue(self, kind="mac"):
        folder = os.path.join(self.locks, f"kuvo-code-heavy-{kind}-{os.getuid()}.queue")
        os.makedirs(folder, exist_ok=True)
        return folder

    def rust_machine(self):
        df = Path(self.locks) / "df"
        df.write_text('#!/bin/sh\necho "disk 0 0 ${TEST_SPACE:-64000000}"\n')
        df.chmod(0o755)

    def test_rust_box_uses_three_distinct_targets_and_respects_pressure(self):
        self.rust_machine()
        self.readings.write_text("12 75 1 5")
        target = Path(self.locks) / "targets"
        target.mkdir()
        (target / "alias").symlink_to(target, target_is_directory=True)
        def job(name, *args):
            return self.run_heavy("rust-box", "cargo", "build", "--target-dir", str(target / name), *args)
        cargo = Path(self.locks) / "cargo"
        cargo.write_text('#!/bin/sh\nshift 3\nif [ "$#" -gt 0 ]; then exec "$@"; fi\n')
        cargo.chmod(0o755)
        with ExitStack() as stack:
            def hold(name):
                return Held([HEAVY, "rust-box", "cargo", "build", "--target-dir", str(target / name)], self.env)
            stack.callback(hold("one").let_go)
            self.assertEqual(job("alias/one")[0], WAITS)
            for values in ("12 75 1 10", "12 30 1 3", "12 75 2 3"):
                self.readings.write_text(values)
                self.assertEqual(job("two")[0], WAITS)
            self.readings.write_text("12 75 1 4")
            self.assertEqual(job("two"), (0, ""))
            self.assertEqual(job("one")[0], WAITS)
            stack.callback(hold("two").let_go)
            stack.callback(hold("three").let_go)
            self.assertEqual(job("four")[0], WAITS)
            self.assertIn("slot 3 pid", self.status()["rust-box"])

    def test_rust_box_skips_a_busy_target_but_drains_for_release_and_age(self):
        self.rust_machine()
        self.readings.write_text("12 73 1 5")
        root = Path(self.locks)
        cargo = root / "cargo"
        cargo.write_text('#!/bin/sh\nshift 3\nexec "$@"\n')
        cargo.chmod(0o755)
        other = ["cargo", "build", "--target-dir", "other", "true"]
        same = ["cargo", "build", "--target-dir", "same"]
        order = root / "order"
        holder = Held([HEAVY, "rust-box", *same], self.env)
        try:
            cmd = ["sh", "-c", 'echo "$1" >> "$2"', "sh"]
            waiting = self.queued("rust-box", [*same, *cmd, "same", order], expected_wait="box compile slot")
            self.assertEqual(self.run_heavy("rust-box", *other), (0, ""))
            ticket, = Path(self.queue("rust-box")).glob("outputs-1-*")
            ticket.write_text(ticket.read_text().rsplit(" ", 1)[0] + " 1\n")
            self.assertIn("slot 2 held back (target busy)", self.status()["rust-box"])
            self.assertEqual(self.run_heavy("rust-box", *other)[0], WAITS)
            release = self.queued("rust-box", [*cmd, "release", order],
                                  KUVO_HEAVY_PRIORITY="high", expected_wait="box compile slot")
            self.assertEqual(self.run_heavy("rust-box", *other)[0], WAITS)
        finally:
            holder.let_go()
        self.assertEqual(release.wait(timeout=20), 0)
        self.assertEqual(waiting.wait(timeout=20), 0)
        self.assertEqual(order.read_text().splitlines(), ["release", "same"])

    def test_rust_box_cannot_overlap_an_unknown_build_or_shared_intermediates(self):
        self.rust_machine()
        self.readings.write_text("12 75 1 3")
        cargo = Path(self.locks) / "cargo"
        cargo.write_text('#!/bin/sh\nshift 1\nexec "$@"\n')
        cargo.chmod(0o755)
        def probe(**extra):
            return self.run_heavy("rust-box", "cargo", "check", "true", CARGO_TARGET_DIR="other", **extra)[0]
        for args, settings in (([], {}), (["cargo", "check"], {"CARGO_TARGET_DIR": "one", "CARGO_BUILD_BUILD_DIR": "build"})):
            owner = Held([HEAVY, "rust-box", *args], dict(self.env, **settings))
            try:
                self.assertEqual(probe(CARGO_BUILD_BUILD_DIR="./build"), WAITS)
                if args:
                    self.assertEqual(probe(), 0)
                    self.assertEqual(probe(KUVO_RELEASE_BUILD="1"), WAITS)
                    self.assertEqual(probe(TEST_SPACE="40000000"), WAITS)
                    (Path(self.queue("rust-box")) / "swapping").write_text(f"{int(time.time())}\n")
                    self.assertEqual(probe(), 0)  # a legacy waiter's light page-in
                    (Path(self.queue("rust-box")) / "swap-rate").write_text(f"{int(time.time())}\n")
                    self.assertEqual(probe(), WAITS)
            finally:
                owner.let_go()

    def test_high_priority_merge_checks_are_not_release_builds(self):
        self.rust_machine()
        self.readings.write_text("12 75 1 4")
        root = Path(self.locks)
        wrapper = root / "cargo-worktree.sh"
        wrapper.write_text('#!/bin/sh\nshift 4\nexec "$@"\n')
        wrapper.chmod(0o755)
        cargo = root / "cargo"
        cargo.write_text('#!/bin/sh\nexit 0\n')
        cargo.chmod(0o755)
        for lane in ("rust-box", "rust"):
            for flag, expected in (("--tests", 0), ("--release", WAITS)):
                command = [HEAVY, lane, str(wrapper), lane, "check", "--workspace", flag]
                owner = Held(command, dict(self.env, KUVO_HEAVY_PRIORITY="high", CARGO_TARGET_DIR="one"))
                try:
                    code, _ = self.run_heavy("rust-box", "cargo", "check", CARGO_TARGET_DIR="other")
                    if lane == "rust-box":
                        self.assertEqual(code, expected)
                    self.assertEqual("release build" in self.status()["box"], expected == WAITS)
                finally:
                    owner.let_go()

    def test_compile_status_shows_why_disk_space_closes_extra_slots(self):
        self.rust_machine()
        self.readings.write_text("12 75 1 4")
        self.env["TEST_SPACE"] = "40000000"
        self.assertIn("slot 2 held back (disk", self.status()["rust-box"])

    def test_old_compiler_handoff_discovers_its_real_outputs(self):
        self.rust_machine()
        self.readings.write_text("12 75 1 4")
        root = Path(self.locks)
        queue = Path(self.queue("rust-box"))
        cargo = root / "cargo"
        cargo.write_text('#!/bin/sh\nshift 1\nexec "$@"\n')
        cargo.chmod(0o755)
        # A waiter that queued before the upgrade re-opens the current script
        # after lockf takes slot one. It has no writer record.
        lock = self.lock("rust-box")
        old = ["/bin/bash", "-c", 'export KUVO_HEAVY_HOLDING="$1:$$"; exec lockf -k "$1" "$2" rust-box cargo check "${@:3}"',
               "sh", lock, HEAVY]
        owner = Held(old, dict(self.env, CARGO_TARGET_DIR="old"))
        try:
            def probe(target):
                return self.run_heavy("rust-box", "cargo", "check", "true", CARGO_TARGET_DIR=target)[0]
            self.assertEqual(probe("old"), WAITS)
            self.assertEqual(probe("other"), 0)
            self.assertEqual((queue / "writer-1").read_text().split()[0], str(owner.process.pid))
        finally:
            owner.let_go()

    def test_legacy_compile_waiter_reserves_only_the_original_slot(self):
        self.rust_machine()
        self.readings.write_text("12 75 1 4")
        queue = Path(self.queue("rust-box"))
        # Simulate the view TURN sees before a pre-upgrade process takes
        # slot one. Only a waiter reopening this very script can be checked.
        older = "1-000000000001-8888-1"
        current = "1-000000000002-9999-1"
        (queue / older).touch()
        (queue / current).touch()
        (queue / ("outputs-" + current)).write_text("shared X X 1\n")
        (queue / "writer-1").write_text(f"{os.getpid()} shared Y Y\n")
        cache = Path(self.locks) / ".kuvo-code-build/heavy-rust-box-2"
        cache.mkdir(parents=True)
        (cache / ".seeded").touch()
        ps = Path(self.locks) / "ps"
        ps.write_text('#!/bin/sh\necho "$TEST_WAITER"\n')
        ps.chmod(0o755)
        def pick(free, command):
            result = subprocess.run([HEAVY, "--rust-pick", free, current, "500"],
                                    cwd=queue, env=dict(self.env, HOME=self.locks, TEST_WAITER=command),
                                    text=True, capture_output=True, timeout=10)
            self.assertEqual(result.returncode, 0, result.stderr)
            return result.stdout.strip()
        regular = f"/bin/sh {HEAVY} rust-box /earlier/scripts/cargo-worktree.sh rust-box build --locked"
        self.assertEqual(pick("23", regular), "2")
        self.assertEqual(pick("123", regular), "")
        self.assertEqual(pick("23", regular + " --release"), "")
        self.assertEqual(pick("23", regular.replace(HEAVY, "/different/heavy.sh")), "")
        self.assertEqual(pick("23", ""), "")

    def test_compile_recognizes_only_safe_manifest_and_config_options(self):
        self.rust_machine()
        self.readings.write_text("12 75 1 4")
        root = Path(self.locks)
        (root / "box").mkdir()
        (root / "scripts").mkdir()
        (root / "box/Cargo.toml").touch()
        script = root / "scripts/cargo-worktree.sh"
        script.write_text("#!/bin/sh\nexit 0\n")
        script.chmod(0o755)
        cargo = root / "cargo"
        cargo.write_text('#!/bin/sh\nshift; exec "$@"\n')
        cargo.chmod(0o755)
        owner = Held([HEAVY, "rust-box", "cargo", "check"], dict(self.env, CARGO_TARGET_DIR="one"))
        try:
            def run(*args):
                return subprocess.run([HEAVY, "rust-box", script, "rust-box", "check", *args],
                                      cwd=root / "box", env=dict(self.env, KUVO_HEAVY_WAIT="0"),
                                      capture_output=True, timeout=15).returncode
            self.assertEqual(run("--manifest-path", "./Cargo.toml"), 0)
            self.assertEqual(run("--config=net.offline=true"), 0)
            self.assertEqual(run("--manifest-path=../elsewhere/Cargo.toml"), WAITS)
            self.assertEqual(run("--config", "build.target-dir='elsewhere'"), WAITS)
        finally:
            owner.let_go()

    def test_recent_compile_samples_allow_light_page_ins_but_reject_heavy_swap(self):
        self.rust_machine()
        self.readings.write_text("12 75 1 5")
        root = Path(self.locks)
        queue = Path(self.queue("rust-box"))
        for name, body in (("cargo", 'shift; exec "$@"'),
                           ("vm_stat", 'echo "Swapins: 20000."'),
                           ("sleep", 'if [ "$1" = 3 ]; then touch "$KUVO_HEAVY_DIR/paused"; fi; exec /bin/sleep "$@"')):
            tool = root / name
            tool.write_text("#!/bin/sh\n" + body + "\n")
            tool.chmod(0o755)
        owner = Held([HEAVY, "rust-box", "cargo", "check"], dict(self.env, CARGO_TARGET_DIR="one"))
        try:
            for pages, expected in ((20000, 0), (19930, 0), (0, WAITS)):
                (queue / "sample").write_text(f"{int(time.time()) - 1} {pages}\n")
                code, _ = self.run_heavy("rust-box", "cargo", "check", "true",
                                         CARGO_TARGET_DIR="two", KUVO_HEAVY_MEMORY="1", KUVO_HEAVY_MEMORY_WAIT_FOR="0")
                self.assertEqual(code, expected)
                self.assertFalse((root / "paused").exists())
        finally:
            owner.let_go()

    def test_box_compile_wait_is_announced_once_in_ticket_order(self):
        holder = Held([HEAVY, "rust-box"], self.env)
        order = Path(self.locks) / "order"

        def join(name, ahead, priority="normal"):
            script = 'echo "$1" >> "$2"'
            age = r", longest wait \d+s" if ahead > 1 else ""
            return self.queued("rust-box", ["sh", "-c", script, "sh", name, str(order)],
                               KUVO_HEAVY_PRIORITY=priority,
                               expected_wait=rf"^Waiting for the box compile slot\. {ahead} ahead{age}\. "
                                             r"This command will start automatically\. No need to check\.$")

        try:
            first = join("first", 1)
            cancelled = join("cancelled", 2)
            cancelled.terminate()
            self.assertEqual(cancelled.wait(timeout=10), 143)
            release = join("release", 1, "high")
            last = join("last", 3)
            self.assertFalse(order.exists())
        finally:
            holder.let_go()
        for job in (release, first, last):
            self.assertEqual(job.wait(timeout=15), 0)
            self.assertEqual(job.stderr.read(), "")
        self.assertEqual(order.read_text().splitlines(), ["release", "first", "last"])
        queue = Path(self.queue("rust-box"))
        self.assertEqual(list(queue.glob("[01]-*")) + list(queue.glob("*claim-*")) +
                         list(queue.glob("identity-*")), [])
        self.assertEqual(self.run_heavy("rust-box", "true"), (0, ""))

    def test_rust_jobs_from_two_worktrees_keep_their_turn_even_after_a_slow_poll(self):
        root = Path(self.locks)
        trees = [root / "tree-a", root / "tree-b"]
        for tree in trees:
            tree.mkdir()
        output = root / "order"
        first = Held([HEAVY, "rust"], self.env)
        jobs = []
        script = 'echo "$1" >> "$2"; sleep 0.2'
        try:
            for i in range(4):
                job = self.queued("rust", ["/bin/sh", "-c", script, "sh", str(i), str(output)],
                                  cwd=trees[i % 2])
                jobs.append(job)
                if i == 0:
                    # Simulate a busy computer where the oldest waiter misses its heartbeat.
                    job.send_signal(signal.SIGSTOP)
                    entry = next(Path(self.queue("rust")).glob(f"1-*-{job.pid}-1"))
                    entry.write_text(f"{int(time.time()) - 120}\n")
            jobs[1].kill()
        finally:
            first.let_go()
        try:
            # A later waiter must not seize the free lane while the oldest is delayed.
            time.sleep(2)
            self.assertFalse(output.exists(), "a later job overtook a living waiter")
        finally:
            jobs[0].send_signal(signal.SIGCONT)
        for i in (0, 2, 3):
            self.assertEqual(jobs[i].wait(timeout=10), 0)
        self.assertEqual(jobs[1].wait(timeout=5), -signal.SIGKILL)
        self.assertEqual(output.read_text().splitlines(), ["0", "2", "3"])

    def test_a_high_priority_job_goes_before_the_normal_ones_waiting_and_each_priority_keeps_its_order(self):
        first = Held([HEAVY, "mac"], self.env)
        output = os.path.join(self.locks, "order")
        jobs = []
        try:
            for name, priority in (("normal1", "normal"), ("high1", "high"), ("normal2", "normal"), ("high2", "high")):
                jobs.append(self.queued("mac", ["/bin/sh", "-c", f"echo {name} >> '{output}'"], KUVO_HEAVY_PRIORITY=priority))
        finally:
            first.let_go()
        for job in jobs:
            self.assertEqual(job.wait(timeout=30), 0)
        with open(output) as f:
            self.assertEqual(f.read().splitlines(), ["high1", "high2", "normal1", "normal2"])

    def test_a_high_priority_job_never_stops_one_running(self):
        first = Held([HEAVY, "mac"], self.env)
        try:
            high = self.queued("mac", ["true"], KUVO_HEAVY_PRIORITY="high")
            self.assertIsNone(first.process.poll(), "the running job was stopped")
            self.assertIsNone(high.poll(), "it ran beside the running job")
        finally:
            first.let_go()
        self.assertEqual(first.process.returncode, 0)
        self.assertEqual(high.wait(timeout=30), 0)

    def test_a_priority_that_isnt_one_is_refused(self):
        code, said = self.run_heavy("box", "true", KUVO_HEAVY_PRIORITY="urgent")
        self.assertEqual(code, 64)
        self.assertIn("KUVO_HEAVY_PRIORITY is high or normal", said)

    def test_jobs_that_come_at_once_while_the_lane_is_held_go_in_turn_high_ones_first(self):
        """Many jobs arriving together: each waits in line, none slips in beside another, and the
        high ones go first, whatever order they came in."""
        first = Held([HEAVY, "mac"], self.env)
        output = os.path.join(self.locks, "order")
        script = f'echo "start $1" >> "{output}"; sleep 0.2; echo "end $1" >> "{output}"'
        names = [("normal", f"n{i}") for i in range(6)] + [("high", f"h{i}") for i in range(2)]
        jobs = []
        try:
            for priority, name in names:  # all started before any says it waits
                job = subprocess.Popen([HEAVY, "mac", "/bin/sh", "-c", script, "sh", name], env=dict(self.env, KUVO_HEAVY_PRIORITY=priority), stdin=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True, start_new_session=True)
                self.addCleanup(lambda job=job: (job.poll() is None and os.killpg(job.pid, signal.SIGKILL), job.wait(timeout=30), job.stderr.close()))
                jobs.append(job)
            for job in jobs:
                self.said_waiting(job, "mac")
        finally:
            first.let_go()
        for job in jobs:
            self.assertEqual(job.wait(timeout=60), 0)
        with open(output) as f:
            lines = f.read().splitlines()
        ran = [line.split()[1] for line in lines[::2]]
        self.assertEqual(lines, [f"{what} {name}" for name in ran for what in ("start", "end")], "two ran at once")
        self.assertEqual(sorted(ran[:2]), ["h0", "h1"])
        self.assertEqual(sorted(ran[2:]), [f"n{i}" for i in range(6)])

    def at_once(self, kind, count, command, **env):
        """`count` jobs told not to wait, started together. Their answers, each within 15 seconds."""
        jobs = [subprocess.Popen([HEAVY, kind, *command], env=dict(self.env, KUVO_HEAVY_WAIT="0", **env), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True) for _ in range(count)]
        for job in jobs:
            self.addCleanup(lambda job=job: (job.poll() is None and os.killpg(job.pid, signal.SIGKILL), job.wait(timeout=30), job.stdout.close(), job.stderr.close()))
        return jobs

    def test_jobs_told_not_to_wait_that_come_at_once_never_wait_and_take_each_slot_once(self):
        """The race between looking at a slot and taking it: of many jobs that find a slot free at
        the same moment, one gets it, and the others say so at once (none waits for it, nor runs
        after it). The winners hold their slots until every other has answered."""
        self.readings.write_text("12 78 1 5")
        for kind, slots, env in (("mac", 1, {}), ("mac-build", 2, {}), ("box", 4, {})):
            for attempt in range(3):
                with self.subTest(kind=kind, attempt=attempt):
                    done = os.path.join(self.locks, f"done-{kind}-{attempt}")
                    # (mac has one slot, and no KUVO_HEAVY_SLOT.)
                    hold = f'echo "${{KUVO_HEAVY_SLOT:-1}}"; while [ ! -f "{done}" ]; do sleep 0.05; done'
                    jobs = self.at_once(kind, 10, ["/bin/sh", "-c", hold], **env)
                    winners, answers = [], []
                    try:
                        deadline = time.monotonic() + 15
                        for job in jobs:
                            ready = select.select([job.stdout], [], [], max(0, deadline - time.monotonic()))[0]
                            self.assertTrue(ready, "a job neither ran nor said it would wait")
                            line = job.stdout.readline()
                            if line:
                                winners.append((job, line.strip()))
                            else:
                                answers.append(job.wait(timeout=15))
                        self.assertEqual(answers, [WAITS] * (10 - slots))
                        self.assertEqual(sorted(slot for _, slot in winners), [str(n + 1) for n in range(slots)])
                    finally:
                        with open(done, "w"):
                            pass
                    for job, _ in winners:
                        self.assertEqual(job.wait(timeout=30), 0)

    def test_told_not_to_wait_it_never_waits_while_others_wait_in_line(self):
        first = Held([HEAVY, "mac"], self.env)
        try:
            self.queued("mac", ["true"])
            self.queued("mac", ["true"], KUVO_HEAVY_PRIORITY="high")
            for priority in ("normal", "high"):
                with self.subTest(priority):
                    started = time.monotonic()
                    code, said = self.run_heavy("mac", "true", KUVO_HEAVY_PRIORITY=priority)
                    self.assertEqual(code, WAITS)
                    self.assertIn("Another mac job is running", said)
                    self.assertLess(time.monotonic() - started, 5)
        finally:
            first.let_go()

    def in_line(self, name, seen=None, kind="mac"):
        """An entry in the lane's queue, as a job waiting in line has (seen: when it last looked)."""
        path = os.path.join(self.queue(kind), name)
        with open(path, "w") as f:
            f.write(f"{int(time.time()) if seen is None else seen}\n")
        return path

    def test_with_its_slot_free_a_job_told_not_to_wait_still_keeps_its_place_in_line(self):
        """A job in line that hasn't taken the free slot yet (it looks once a second; here, one that
        never looks) is before a normal job told not to wait, which says so, and after a high one,
        which goes. One whose process is gone holds no one up."""
        waiting = self.in_line(f"1-000000000000-{os.getpid()}-1")
        code, said = self.run_heavy("mac", "true")
        self.assertEqual(code, WAITS)
        self.assertIn("Another mac job is waiting for its turn ahead of this one", said)
        self.assertEqual(self.run_heavy("mac", "true", KUVO_HEAVY_PRIORITY="high")[0], 0)
        gone = subprocess.Popen(["true"])
        gone.wait()
        os.rename(waiting, os.path.join(self.queue(), f"0-000000000000-{gone.pid}-1"))
        self.assertEqual(self.run_heavy("mac", "true"), (0, ""))
        self.assertEqual(sorted(name for name in os.listdir(self.queue()) if name[0] in "01"), [], "it left an entry in line")

    def test_a_reused_pid_holds_no_one_up(self):
        """The original waiter died and its PID belongs to another process."""
        entry = Path(self.in_line(f"0-000000000000-{os.getpid()}-1"))
        entry.write_text(f"{int(time.time()) - 120}\n")
        entry.with_name("identity-" + entry.name).write_text("Mon Jan  1 00:00:00 2000\n")
        self.assertEqual(self.run_heavy("mac", "true"), (0, ""))
        # One that never said when (cut short as it did) neither.
        open(os.path.join(self.queue(), f"0-000000000001-{os.getpid()}-1"), "w").close()
        self.assertEqual(self.run_heavy("mac", "true"), (0, ""))

    def test_rust_live_claim_does_not_expire_and_dead_claim_is_reclaimed(self):
        queue = Path(self.queue("rust"))
        claim = queue / "claim-1"
        identity = queue / "identity-claim-1"
        owner = subprocess.Popen(["sleep", "30"])
        self.addCleanup(lambda: (owner.poll() is None and owner.kill(), owner.wait()))
        claim.write_text(f"{owner.pid} {int(time.time()) - 120}\n")
        identity.write_text(subprocess.check_output(
            ["ps", "-o", "lstart=", "-p", str(owner.pid)], text=True).strip() + "\n")
        self.assertEqual(self.run_heavy("rust", "true")[0], WAITS)
        owner.kill()
        owner.wait(timeout=5)
        self.assertEqual(self.run_heavy("rust", "true")[0], 0)

    def test_a_new_job_goes_after_those_in_line_whatever_became_of_the_last_number(self):
        self.in_line(f"1-000000000005-{os.getpid()}-1")
        open(os.path.join(self.queue(), "sequence"), "w").close()  # cut short as it was written
        code, said = self.run_heavy("mac", "true")
        self.assertEqual(code, WAITS)
        self.assertIn("waiting for its turn ahead of this one", said)

    def test_a_job_in_a_sandbox_that_cant_signal_others_keeps_them_in_line(self):
        """Some sandboxes refuse to signal a process outside them: it still runs, and its job stays
        in line before this one."""
        if not shutil.which("sandbox-exec"):
            self.skipTest("no sandbox-exec")
        other = subprocess.Popen(["sleep", "60"])
        self.addCleanup(lambda: (other.kill(), other.wait()))
        self.in_line(f"1-000000000000-{other.pid}-1")
        profile = "(version 1)(allow default)(deny signal)(allow signal (target same-sandbox))"
        result = subprocess.run(["sandbox-exec", "-p", profile, HEAVY, "mac", "true"], env=dict(self.env, KUVO_HEAVY_WAIT="0"), capture_output=True, text=True, timeout=30)
        if "Operation not permitted" in result.stderr and "sandbox" in result.stderr:
            self.skipTest("sandbox-exec isn't allowed here")
        self.assertEqual(result.returncode, WAITS, result.stderr)
        self.assertIn("waiting for its turn ahead of this one", result.stderr)

    def test_the_time_limit_counts_from_when_the_job_gets_its_slot(self):
        """It waits in line longer than its limit and isn't stopped for it: its limit starts when it
        starts, and then it is stopped on time."""
        first = Held([HEAVY, "mac"], self.env)
        try:
            job = self.queued("mac", ["sleep", "30"], KUVO_HEAVY_LIMIT="3s")
            time.sleep(4)
            self.assertIsNone(job.poll(), "it was stopped while it waited")
        finally:
            first.let_go()
        started = time.monotonic()
        self.assertEqual(job.wait(timeout=30), 124)
        self.assertGreater(time.monotonic() - started, 2.5, "its limit counted while it waited")
        self.assertIn("ran past its time limit (3s)", job.stderr.read())

    def test_two_box_jobs_waiting_in_line_take_both_slots_at_once(self):
        one, two = Held([HEAVY, "box"], self.env), Held([HEAVY, "box"], self.env)
        seen = os.path.join(self.locks, "seen")
        # Each says its slot and runs until both have: only together do both finish.
        meet = f'echo "$KUVO_HEAVY_SLOT" >> "{seen}"; n=0; while [ "$(wc -l < "{seen}")" -lt 2 ]; do n=$((n + 1)); [ $n -lt 300 ] || exit 3; sleep 0.05; done'
        try:
            jobs = [self.queued("box", ["/bin/sh", "-c", meet], expected_wait=rf"\. {ahead} ahead\b")
                    for ahead in (2, 3)]
        finally:
            two.let_go()
            one.let_go()
        self.assertEqual([job.wait(timeout=30) for job in jobs], [0, 0])
        with open(seen) as f:
            self.assertEqual(sorted(f.read().split()), ["1", "2"])

    def test_a_job_inside_its_kinds_job_runs_at_once(self):
        nested = f'KUVO_HEAVY_WAIT=0 "{HEAVY}" mac true'
        result = subprocess.run([HEAVY, "mac", "/bin/sh", "-c", nested], env=self.env, timeout=30)
        self.assertEqual(result.returncode, 0)

    def test_opposite_acquisitions_never_queue_under_another_lock(self):
        # Take both locks before either job asks for the other. Hold them until
        # both have answered, so even the faster one cannot free the other's lane.
        with ExitStack() as stack:
            jobs = []
            for outer, inner, env in (("rust", "rust-box", self.env), ("rust-box", "rust", self.refused_ps())):
                gate = os.path.join(self.locks, outer)
                os.mkfifo(gate)
                pipe = os.open(gate, os.O_RDWR)
                stack.callback(os.close, pipe)
                command = 'echo ready; read x < "$1"; "$2" "$3" true; echo $?; read x < "$1"'
                job = subprocess.Popen([HEAVY, outer, "sh", "-c", command, "sh", gate, HEAVY, inner],
                                       env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
                jobs.append((job, pipe))
                stack.callback(job.stdout.close)
                stack.callback(job.wait, timeout=30)
                stack.callback(job.terminate)
                self.assertEqual(job.stdout.readline(), "ready\n")
            for _, pipe in jobs:
                os.write(pipe, b"go\n")
            for job, _ in jobs:
                self.assertTrue(select.select([job.stdout], [], [], 10)[0])
                self.assertIn("another lane", job.stdout.readline())
                self.assertEqual(job.stdout.readline(), f"{WAITS}\n")
            for job, pipe in jobs:
                os.write(pipe, b"done\n")
                self.assertEqual(job.wait(timeout=30), 0)
        for kind in ("rust", "rust-box"):
            self.assertFalse(list(Path(self.queue(kind)).glob("[01]-*")))
            self.assertEqual(self.run_heavy(kind, "true")[0], 0)

    def test_a_long_observation_leaves_both_test_slots_free(self):
        self.assertEqual(self.run_heavy("observe", "true")[0], 0)
        code, message = self.run_heavy("box", HEAVY, "observe", "true")
        self.assertEqual(code, 64)
        self.assertIn("run heavy.sh observe directly", message)
        claim = f"{self.lock('box')}:{os.getpid()}"
        self.assertEqual(self.run_heavy("observe", "true", KUVO_HEAVY_HELD=claim)[0], 0)
        self.assertEqual(self.run_heavy("observe", "true", KUVO_HEAVY_HELD=claim, PATH=self.refused_ps()["PATH"])[0], 0)
        with ExitStack() as stack:
            for kind in ("observe", "box", "box"):
                stack.callback(Held([HEAVY, kind], self.env).let_go)
            for kind in ("observe", "box"):
                self.assertEqual(self.run_heavy(kind, "true")[0], WAITS)
        self.assertEqual(self.run_heavy("observe", "cargo", "test")[0], 64)
        self.assertEqual(self.run_heavy("observe", "node", "--test", "never-run")[0], 64)
        self.assertEqual(self.run_heavy("observe", "true", KUVO_HEAVY_LOAD="-1")[0], WAITS)

    def test_low_disk_still_stops_the_writer_before_cargo(self):
        with tempfile.TemporaryDirectory() as home:
            scripts = Path(home) / "scripts"
            scripts.mkdir()
            for name in ("cargo-box.sh", "heavy.sh", "cargo-worktree.sh", "sccache-server.sh"):
                shutil.copy2(Path(HEAVY).with_name(name), scripts / name)
            (Path(home) / "box").mkdir()
            (Path(home) / "box/Cargo.toml").touch()
            (scripts / "df").write_text("#!/bin/sh\necho 'disk 20000 18000 2000 90% /'\n")
            (scripts / "df").chmod(0o755)
            env = {k: v for k, v in self.env.items() if not k.startswith(("CARGO_", "RUST", "KUVO_SHARED_"))}
            env.update(HOME=home, PATH=str(scripts) + os.pathsep + env["PATH"])
            result = subprocess.run([scripts / "cargo-box.sh", "check"], env=env, capture_output=True, text=True, timeout=30)
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("Not enough free disk space", result.stderr)

    def test_live_jobs_of_the_previous_copy_still_own_their_slots(self):
        old = self.previous_heavy("d870fa7ce0")
        with ExitStack() as stack:
            for kind in ("rust", "rust-box", "box", "box"):
                stack.callback(Held([old, kind], self.env).let_go)
            for kind in ("rust", "rust-box", "box"):
                self.assertEqual(self.run_heavy(kind, "true")[0], WAITS)
            # A newer checkout can use its own observation lock before main switches.
            self.assertEqual(self.run_heavy("observe", "true", KUVO_HEAVY_CANONICAL=old)[0], 0)
        for kind in ("rust", "rust-box", "box"):
            self.assertEqual(self.run_heavy(kind, "true")[0], 0)

    def test_the_mac_helper_has_its_own_turn_after_rust(self):
        # Reach the signer and fail there. No real compiler, app, key or signing.
        root = Path(self.locks).resolve()
        scripts = root / "scripts"
        scripts.mkdir()
        (root / "gpui").mkdir()
        for name in ("heavy.sh", "build-version.sh", "build-desktop-app.sh", "build-mac-program.sh", "assemble-desktop-app.sh"):
            shutil.copy2(Path(HEAVY).with_name(name), scripts / name)
        for name in ("LICENSE", "NOTICE", "THIRD_PARTY_LICENSES.txt", "gpui/LICENSES-DEPS.md", "gpui/kuvo/mac/Info.plist"):
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).touch()
        for cpu in ("aarch64", "x86_64"):
            for system in ("apple-darwin", "unknown-linux-musl", "pc-windows-gnullvm"):
                folder = root / f"rust-program-{cpu}-{system}"
                folder.mkdir()
                for exe in ("kuvo-box", "kuvo-keeper", "kuvo-box.exe", "kuvo-keeper.exe", "kuvo-starter.exe", "libunwind.dll"):
                    (folder / exe).write_text("fixture")

        def tool(name, body):
            program = scripts / name
            program.write_text("""#!/bin/sh
set -eu
case "$* $(/usr/bin/env)" in
    *pipe-canary*) echo "${0##*/}" >>"$HOME/leak"; exit 19 ;;
esac
""" + body + "\n")
            program.chmod(0o755)

        tool("sccache-server.sh", "true")
        tool("dirname", 'exec /usr/bin/dirname "$@"')
        (scripts / "heavy.sh").rename(scripts / "lane.sh")
        tool("heavy.sh", 'exec "$HOME/scripts/lane.sh" "$@"')
        tool("cargo", """
            heavy.sh --holds rust
            if heavy.sh --holds mac-build; then exit 15; fi
            mkdir -p release
            cp /usr/bin/true release/kuvo
            printf '{"target_directory":"%s"}' "$PWD"
        """)
        tool("xcrun", 'heavy.sh --holds mac-build\necho icon > "$4/AppIcon.icns"')
        tool("build-helper.sh", """
            heavy.sh --holds mac-build
            if heavy.sh --holds rust; then exit 16; fi
            mkdir "$1"
            touch "$1/kuvo-keys"
        """)
        tool("sparkle.sh", 'heavy.sh --holds mac-build\necho "$HOME"')
        tool("ditto", 'mkdir -p "$2/Versions/B/Resources"')
        tool("plutil", "true")
        tool("strip", "true")
        tool("lipo", "exit 1")
        # Linux's and Windows's packs are made already: only the Mac's two are made here.
        for cpu in ("aarch64", "x86_64"):
            for system in ("unknown-linux-musl", "pc-windows-gnullvm"):
                pack = root / f"made/{cpu}-{system}/box-0.0.0-{cpu}-{system}.tar.gz"
                pack.parent.mkdir(parents=True)
                pack.write_text("made before")
        tool("box-release.sh", """
            case "$2" in *-apple-darwin) ;; *) exit 18 ;; esac
            mkdir "$5"
            touch "$5/box-$4-$2.tar.gz" "$5/kuvo-install-bin" "$5/kuvo-install"
        """)
        tool("node", """
            if [ "$1" = -e ]; then printf '%s' "$PWD"; exit 0; fi
            test "$1" = scripts/sign-box.mjs
            test "$2" = --key-stdin
            test "$(cat "${4%/*}"/box-0.0.0-*-linux-musl.tar.gz "${4%/*}"/box-0.0.0-*-gnullvm.tar.gz)" = "made beforemade beforemade beforemade before"
            test "$(cat)" = 'pipe-canary
second line'
            touch "$HOME/arrived"
            exit 17
        """)
        env = dict(self.env, HOME=str(root), OUT=str(root / "build"), PATH=str(scripts) + os.pathsep + self.env["PATH"],
                   NODE="node", RUST_PROGRAMS=str(root), MADE_PACKS=str(root / "made"), KUVO_BOX_SIGNING_KEY="pipe-canary\nsecond line",
                   BOX_SIGNING_KEY="inherited", BOX_KEY="pipe-canary")
        result = subprocess.run([scripts / "build-desktop-app.sh"], env=env, cwd=root, capture_output=True, text=True, timeout=30)
        if (root / "leak").exists():
            self.fail("key in argv or environment of " + (root / "leak").read_text())
        self.assertTrue((root / "arrived").exists(), result.stderr)
        self.assertEqual(result.returncode, 17, result.stderr)
        self.assertFalse((root / "build/Kuvo.app").exists())
        # Exercise the real reader too. Use a disposable key and a tiny local
        # manifest. Only a signature from this exact key can pass.
        (root / "box.json").write_text('{"version":"0.0.0"}')
        signer = Path(HEAVY).with_name("sign-box.mjs").resolve()
        subprocess.run(["node", "-e", r"""
            const c = require("node:crypto");
            const { privateKey, publicKey } = c.generateKeyPairSync("ed25519");
            const input = privateKey.export({ type: "pkcs8", format: "pem" });
            const signed = JSON.parse(require("node:child_process").execFileSync(process.execPath,
              [process.argv[1], "--key-stdin", "0.0.0", "box.json", "https://example.invalid/box", "box.json"], {input}));
            const bytes = Buffer.concat([Buffer.from("kuvo-box v1\n"), Buffer.from(signed.manifest, "base64")]);
            if (!c.verify(null, bytes, publicKey, Buffer.from(signed.signature, "base64"))) process.exit(1);
        """, signer], cwd=root, env={"HOME": str(root), "PATH": self.env["PATH"]}, check=True, timeout=15)

    def test_the_longest_scenarios_start_each_stream_and_every_selection_stays(self):
        def streams(*names):
            script = Path(HEAVY).with_name("scenario-streams.py")
            result = subprocess.run([sys.executable, script, self.locks, "12", *names],
                                    env=self.env, capture_output=True, text=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            a, b = result.stdout.rstrip("\n").split("|")
            self.assertCountEqual((a + " " + b).split(), names)
            return a.split(), b.split()

        self.assertEqual(streams(), ([], []))
        self.assertEqual(streams("x", "y", "z"), (["x", "z"], ["y"]))
        for n in (9, 10, 11, 12):
            folder = Path(self.locks) / f"after-{n}"
            folder.mkdir()
            for name, cost in (("cuts", 13), ("queue", 1055), ("restore", 12), ("traffic", 1015), ("settings", 129)):
                if n == 12 or (n == 11 and name == "cuts"):
                    cost = 5000
                (folder / f"{name}.tap").write_text(f"# pass 1\n# duration_ms {cost * 1000}\n")
        (folder.parent / "after-11" / "traffic.tap").write_text("# pass 0\n# duration_ms 5\n")
        (folder.parent / "after-11" / "queue.tap").write_text("TAP version 13\n")
        self.assertEqual(streams("restore", "queue", "cuts", "traffic", "settings"),
                         (["queue", "cuts", "restore"], ["traffic", "settings"]))

    def lock(self, name):
        return os.path.join(self.locks, f"kuvo-code-heavy-{name}-{os.getuid()}.lock")

    def test_two_mac_build_jobs_run_at_once_each_in_a_build_folder_of_its_own_and_a_third_waits(self):
        # Any caller: nothing to opt into.
        first = Held([HEAVY, "mac-build"], self.env)
        try:
            second = Held([HEAVY, "mac-build"], self.env)
            try:
                self.assertEqual(first.seen, "|1|-1")
                self.assertEqual(second.seen, "|2|-2")
                code, said = self.run_heavy("mac-build", "true")
                self.assertEqual(code, WAITS)
                self.assertIn("Another mac-build job is running", said)
                self.assertEqual(self.run_heavy("box", "true")[0], 0)
            finally:
                second.let_go()
        finally:
            first.let_go()
        self.assertEqual(self.run_heavy("mac-build", "true")[0], 0)

    def test_a_third_mac_build_job_takes_whichever_slot_frees_first(self):
        first, second = Held([HEAVY, "mac-build"], self.env), Held([HEAVY, "mac-build"], self.env)
        third = None
        try:
            third = subprocess.Popen([HEAVY, "mac-build", "/bin/sh", "-c", 'echo "$KUVO_HEAVY_SLOT$KUVO_HEAVY_BUILD_SUFFIX"'], env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            self.assertIn("Waiting for another mac-build job", third.stderr.readline())
            self.assertIsNone(third.poll(), "it ran with both slots taken")
            second.let_go()
            out, _ = third.communicate(timeout=30)
            self.assertEqual((third.returncode, out), (0, "2-2\n"))
        finally:
            first.let_go()
            if third is not None and third.poll() is None:
                third.kill()
                third.wait()

    def test_a_mac_build_job_runs_beside_a_legacy_mac_job(self):
        legacy = Held([HEAVY, "mac"], self.env)
        try:
            self.assertEqual(self.run_heavy("mac-build", "true")[0], 0)
            one, two = Held([HEAVY, "mac-build"], self.env), Held([HEAVY, "mac-build"], self.env)
            try:
                self.assertEqual((one.seen, two.seen), ("|1|-1", "|2|-2"))
            finally:
                two.let_go()
                one.let_go()
        finally:
            legacy.let_go()
        build = Held([HEAVY, "mac-build"], self.env)
        try:
            self.assertEqual(self.run_heavy("mac", "true")[0], 0)
        finally:
            build.let_go()

    def test_a_job_that_still_says_mac_for_a_build_does_not_block_mac_build_and_still_excludes_mac(self):
        """What an older script does, under the one mac lock as before: no mac-build slot is theirs."""
        old = Held(["lockf", "-k", self.lock("mac")], self.env)
        try:
            one, two = Held([HEAVY, "mac-build"], self.env), Held([HEAVY, "mac-build"], self.env)
            try:
                self.assertEqual((one.seen, two.seen), ("|1|-1", "|2|-2"))
            finally:
                two.let_go()
                one.let_go()
            self.assertEqual(self.run_heavy("mac", "true")[0], WAITS)
        finally:
            old.let_go()

    def previous_heavy(self, revision="de71a5b7b"):
        """The script of an older checkout, to run beside this one."""
        source = subprocess.run(["git", "show", f"{revision}:scripts/heavy.sh"], cwd=os.path.dirname(HEAVY), capture_output=True, text=True)
        if source.returncode != 0:
            self.skipTest("the previous heavy.sh isn't in this checkout's history")
        folder = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, folder, ignore_errors=True)
        path = os.path.join(folder, "heavy.sh")
        with open(path, "w") as f:
            f.write(source.stdout)
        os.chmod(path, 0o755)
        return path

    def test_the_previous_heavy_sh_runs_mac_beside_mac_build_jobs(self):
        old = self.previous_heavy()
        before = Held([old, "mac"], self.env)
        try:
            one, two = Held([HEAVY, "mac-build"], self.env), Held([HEAVY, "mac-build"], self.env)
            try:
                self.assertEqual((one.seen, two.seen), ("|1|-1", "|2|-2"))
                result = subprocess.run([old, "mac", "true"], env=dict(self.env, KUVO_HEAVY_WAIT="0"), capture_output=True, text=True, timeout=30)
                self.assertEqual(result.returncode, WAITS)
                self.assertIn("Another mac job is running", result.stderr)
            finally:
                two.let_go()
                one.let_go()
        finally:
            before.let_go()

    def test_a_job_inside_a_mac_build_job_runs_at_once_in_the_same_slot(self):
        env = self.env
        holds = lambda *command: subprocess.run(command, env=env, timeout=30).returncode
        slot = lambda *command: subprocess.run(command, env=dict(env, KUVO_HEAVY_WAIT="0"), capture_output=True, text=True, timeout=30).stdout.strip()
        self.assertEqual(holds(HEAVY, "--holds", "mac-build"), 1)
        self.assertEqual(holds(HEAVY, "mac-build", HEAVY, "--holds", "mac-build"), 0)
        self.assertEqual(holds(HEAVY, "mac-build", HEAVY, "--holds", "mac"), 1)  # not mac's turn
        inner = ["/bin/sh", "-c", f'"{HEAVY}" mac-build /bin/sh -c \'echo "$KUVO_HEAVY_SLOT$KUVO_HEAVY_BUILD_SUFFIX"\'']
        self.assertEqual(slot(HEAVY, "mac-build", *inner), "1-1")
        first = Held([HEAVY, "mac-build"], env)  # slot 1 taken: the next job and its nested one are on slot 2
        try:
            self.assertEqual(slot(HEAVY, "mac-build", *inner), "2-2")
        finally:
            first.let_go()
        # Stale values from a slot 2 shell, under slot 1's lock: slot 1's.
        stale = dict(env, KUVO_HEAVY_WAIT="0", KUVO_HEAVY_SLOT="2", KUVO_HEAVY_BUILD_SUFFIX="-2")
        result = subprocess.run(["lockf", "-k", self.lock("mac-build"), HEAVY, "mac-build", "/bin/sh", "-c", 'echo "$KUVO_HEAVY_SLOT$KUVO_HEAVY_BUILD_SUFFIX"'], env=stale, capture_output=True, text=True, timeout=30)
        self.assertEqual((result.returncode, result.stdout.strip()), (0, "1-1"))

    def test_a_mac_build_job_started_without_ps_takes_a_slot_too(self):
        env = self.refused_ps()
        first = Held([HEAVY, "mac-build"], env)
        try:
            second = Held([HEAVY, "mac-build"], env)
            try:
                self.assertEqual((first.seen, second.seen), ("|1|-1", "|2|-2"))
                self.assertEqual(subprocess.run([HEAVY, "mac-build", "true"], env=dict(env, KUVO_HEAVY_WAIT="0"), timeout=30).returncode, WAITS)
            finally:
                second.let_go()
        finally:
            first.let_go()

    def test_box_uses_extra_slots_only_while_there_is_room(self):
        with ExitStack() as stack:
            for _ in range(2):
                stack.callback(Held([HEAVY, "box"], self.env).let_go)
            for values, reason in (("12 78 1 10", "load"), ("12 39 1 5", "memory"),
                                   ("12 78 2 5", "pressure"), ("", "unknown")):
                with self.subTest(values=values):
                    self.readings.write_text(values)
                    self.assertEqual(self.run_heavy("box", "true")[0], WAITS)
                    line = self.status()["box"]
                    for n in (3, 4):
                        self.assertIn(f"slot {n} held back ({reason})", line)
            job = self.queued("box", ["sh", "-c", 'echo "$KUVO_HEAVY_SLOT"'])
            self.readings.write_text("12 78 1 5")
            self.assertEqual(job.communicate(timeout=30)[0], "3\n")
            self.assertEqual(job.returncode, 0)
            for n, env in ((3, self.env), (4, self.refused_ps())):
                # Re-enter after pressure rises. A stale slot and suffix must not survive.
                script = """echo '12 78 2 5' > "$KUVO_HEAVY_DIR/readings"
                    "$1" --holds box && KUVO_HEAVY_SLOT=1 KUVO_HEAVY_BUILD_SUFFIX=-1 "$1" box sh -c '
                        echo "$KUVO_HEAVY_SLOT|${KUVO_HEAVY_BUILD_SUFFIX-}"'"""
                result = subprocess.run([HEAVY, "box", "sh", "-c", script, "sh", HEAVY],
                                        env=dict(env, KUVO_HEAVY_WAIT="0"), capture_output=True, text=True, timeout=30)
                self.assertEqual((result.returncode, result.stdout), (0, f"{n}|\n"), result.stderr)
                self.readings.write_text("12 78 1 5")
                if n == 3:
                    third = Held([HEAVY, "box"], self.env)
                    stack.callback(third.let_go)
                    self.assertIn("slot 3 pid", self.status()["box"])

    def test_box_swap_still_limits_extra_slots_after_the_initial_wait_expires(self):
        self.readings.write_text("12 78 1 5")
        with ExitStack() as stack:
            for _ in range(2):
                stack.callback(Held([HEAVY, "box"], self.env).let_go)
            vm_stat = Path(self.locks) / "vm_stat"
            vm_stat.write_text("""#!/bin/sh
echo "Mach Virtual Memory Statistics: (page size of 16384 bytes)"
echo "Swapouts: $(date +%s)000."
""")
            vm_stat.chmod(0o755)
            code, _ = self.run_heavy("box", "true", KUVO_HEAVY_MEMORY="1", KUVO_HEAVY_MEMORY_WAIT_FOR="0")
            self.assertEqual(code, WAITS)
            self.assertIn("slot 3 held back (swap)", self.status()["box"])
            (Path(self.queue("box")) / "swapping").write_text("1\n")
            self.assertEqual(self.run_heavy("box", "true")[0], 0)

    def test_box_release_blocks_extra_slots_and_the_waiter_sees_it_end(self):
        self.readings.write_text("12 78 1 5")
        with ExitStack() as stack:
            for _ in range(2):
                stack.callback(Held([HEAVY, "box"], self.env).let_go)
            ordinary = Held([HEAVY, "rust-box"], self.env)
            try:
                self.assertEqual(self.run_heavy("box", "true")[0], 0)
            finally:
                ordinary.let_go()
            for kind, env in (("rust-box", {"KUVO_RELEASE_BUILD": "1"}), ("rust", {"KUVO_HEAVY_PRIORITY": "high"})):
                release = Held([HEAVY, kind], dict(self.env, **env))
                try:
                    self.assertIn("slot 3 held back (release build)", self.status()["box"])
                    job = self.queued("box", ["sh", "-c", 'echo "$KUVO_HEAVY_SLOT"'])
                finally:
                    release.let_go()
                self.assertEqual(job.communicate(timeout=30)[0], "3\n")

    def test_box_extra_slots_keep_the_same_line_with_an_old_copy(self):
        old = self.previous_heavy("5f542849d3")
        output = Path(self.locks) / "order"
        with ExitStack() as stack:
            stack.callback(Held([old, "box"], self.env).let_go)
            stack.callback(Held([HEAVY, "box"], self.env).let_go)

            def join(helper, name, priority="normal"):
                command = ["sh", "-c", f'echo {name} "$KUVO_HEAVY_SLOT" >> "{output}"']
                return self.queued("box", command, helper=helper, KUVO_HEAVY_PRIORITY=priority)
            first = join(old, "first")
            second_job = join(HEAVY, "second")
            dead = join(HEAVY, "dead", "high")
            high = join(HEAVY, "high", "high")
            dead.kill()
            dead.wait(timeout=30)
            self.readings.write_text("12 78 1 5")
            self.assertEqual(high.wait(timeout=30), 0)
            self.assertEqual(self.run_heavy("box", "true")[0], WAITS)
            self.assertEqual(output.read_text(), "high 3\n")
        for job in (first, second_job):
            self.assertEqual(job.wait(timeout=30), 0)
        self.assertCountEqual([line.split()[0] for line in output.read_text().splitlines()], ["high", "first", "second"])

    def test_two_box_jobs_run_at_once_each_knowing_its_slot_and_a_third_waits(self):
        # Any caller: nothing to opt into. No simulator and no build folder: only its slot's number.
        first = Held([HEAVY, "box"], self.env)
        try:
            second = Held([HEAVY, "box"], self.env)
            try:
                self.assertEqual((first.seen, second.seen), ("|1|", "|2|"))
                code, said = self.run_heavy("box", "true")
                self.assertEqual(code, WAITS)
                self.assertIn("All available box slots are busy", said)
                self.assertEqual(self.run_heavy("mac-build", "true")[0], 0)
            finally:
                second.let_go()
        finally:
            first.let_go()
        self.assertEqual(self.run_heavy("box", "true")[0], 0)

    def test_a_third_box_job_takes_whichever_slot_frees_first(self):
        first, second = Held([HEAVY, "box"], self.env), Held([HEAVY, "box"], self.env)
        third = None
        try:
            third = subprocess.Popen([HEAVY, "box", "/bin/sh", "-c", 'echo "$KUVO_HEAVY_SLOT"'], env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            self.assertIn("Waiting for another box job", third.stderr.readline())
            self.assertIsNone(third.poll(), "it ran with both slots taken")
            second.let_go()
            out, _ = third.communicate(timeout=30)
            self.assertEqual((third.returncode, out), (0, "2\n"))
        finally:
            first.let_go()
            if third is not None and third.poll() is None:
                third.kill()
                third.wait()

    def test_an_older_copys_box_job_holds_slot_one_alone_and_a_new_one_runs_beside_it(self):
        """An older copy's job holds the one box lock it always had: a new job takes slot 2 beside
        it, and a third waits for either."""
        old = Held(["lockf", "-k", self.lock("box")], self.env)
        try:
            new = Held([HEAVY, "box"], self.env)
            try:
                self.assertEqual(new.seen, "|2|")
                self.assertEqual(self.run_heavy("box", "true")[0], WAITS)
            finally:
                new.let_go()
        finally:
            old.let_go()

    def test_a_job_inside_a_box_job_runs_at_once_in_the_same_slot(self):
        env = self.env
        holds = lambda *command: subprocess.run(command, env=env, timeout=30).returncode
        slot = lambda *command, **more: subprocess.run(command, env=dict(env, KUVO_HEAVY_WAIT="0", **more), capture_output=True, text=True, timeout=30).stdout.strip()
        self.assertEqual(holds(HEAVY, "--holds", "box"), 1)
        self.assertEqual(holds(HEAVY, "box", HEAVY, "--holds", "box"), 0)
        say = 'echo "$KUVO_HEAVY_SLOT||${KUVO_HEAVY_BUILD_SUFFIX-}"'
        inner = ["/bin/sh", "-c", f'"{HEAVY}" box /bin/sh -c {shlex.quote(say)}']
        self.assertEqual(slot(HEAVY, "box", *inner), "1||")
        first = Held([HEAVY, "box"], env)  # slot 1 taken: the next job and its nested one are on slot 2
        try:
            self.assertEqual(slot(HEAVY, "box", *inner), "2||")
            self.assertEqual(holds(HEAVY, "box", HEAVY, "--holds", "box"), 0)
        finally:
            first.let_go()
        # What a shell in a slot 2 job, or in a build job around it, left in the
        # environment, under slot 1's lock: slot 1's, and nothing of theirs.
        stale = dict(KUVO_HEAVY_SLOT="2", KUVO_HEAVY_BUILD_SUFFIX="-2")
        self.assertEqual(slot("lockf", "-k", self.lock("box"), HEAVY, "box", "/bin/sh", "-c", say, **stale), "1||")

    def test_a_script_can_ask_whether_its_kinds_turn_is_held(self):
        holds = lambda *command: subprocess.run(command, env=self.env, timeout=30).returncode
        self.assertEqual(holds(HEAVY, "--holds", "mac"), 1)
        self.assertEqual(holds(HEAVY, "mac", HEAVY, "--holds", "mac"), 0)
        self.assertEqual(holds(HEAVY, "rust", HEAVY, "--holds", "mac"), 1)

    def test_the_day_before_jobs_started_the_old_way_and_these_take_turns(self):
        """Until the 28th, other checkouts start jobs under the old single lock: one of those holds
        up every kind, and one of these holds that lock as it runs, so none starts beside it."""
        transition = dict(self.env, KUVO_HEAVY_OLD_UNTIL="20991231")
        old = os.path.join(self.locks, f"kuvo-code-heavy-{os.getuid()}.lock")
        job = Held(["lockf", "-k", old], transition)
        try:
            for kind in ("mac", "mac-build", "box"):
                code, said = self.run_heavy(kind, "true", KUVO_HEAVY_OLD_UNTIL="20991231")
                self.assertEqual(code, WAITS, kind)
                self.assertIn("started the old way", said)
        finally:
            job.let_go()
        mac = Held([HEAVY, "mac"], transition)
        try:
            taken = subprocess.run(["lockf", "-ks", "-t", "0", old, "true"], timeout=30)
            self.assertNotEqual(taken.returncode, 0, "an old-style job would start beside it")
        finally:
            mac.let_go()
        # From the 29th, it holds nothing up.
        job = Held(["lockf", "-k", old], self.env)
        try:
            self.assertEqual(self.run_heavy("mac", "true")[0], 0)
        finally:
            job.let_go()
        inside = subprocess.run(["lockf", "-k", old, HEAVY, "mac", "true"], env=dict(transition, KUVO_HEAVY_WAIT="0"), timeout=30)
        self.assertEqual(inside.returncode, 0, "a job inside an old-style one runs at once")

    def refused_ps(self):
        """The environment of an Auto session, where the sandbox refuses `ps`: a stand-in that
        fails, first on PATH."""
        folder = tempfile.mkdtemp()
        stand_in = os.path.join(folder, "ps")
        with open(stand_in, "w") as f:
            f.write("#!/bin/sh\nexit 1\n")
        os.chmod(stand_in, 0o755)
        return dict(self.env, PATH=folder + os.pathsep + self.env["PATH"])

    def test_without_ps_a_job_runs_and_still_knows_it_holds_its_turn(self):
        env = self.refused_ps()
        result = subprocess.run([HEAVY, "mac", "true"], env=dict(env, KUVO_HEAVY_WAIT="0"), timeout=30)
        self.assertEqual(result.returncode, 0)
        holds = lambda *command: subprocess.run(command, env=env, timeout=30).returncode
        self.assertEqual(holds(HEAVY, "--holds", "mac"), 1)
        self.assertEqual(holds(HEAVY, "mac", HEAVY, "--holds", "mac"), 0)
        self.assertEqual(holds(HEAVY, "rust", HEAVY, "--holds", "mac"), 1)
        nested = f'KUVO_HEAVY_WAIT=0 "{HEAVY}" mac true'
        self.assertEqual(subprocess.run([HEAVY, "mac", "/bin/sh", "-c", nested], env=env, timeout=30).returncode, 0)

    def test_without_ps_a_job_still_waits_for_another_holding_the_lock(self):
        env = self.refused_ps()
        mac = Held([HEAVY, "mac"], env)
        try:
            result = subprocess.run([HEAVY, "mac", "true"], env=dict(env, KUVO_HEAVY_WAIT="0"), capture_output=True, text=True, timeout=30)
            self.assertEqual(result.returncode, WAITS)
            self.assertIn("Another mac job is running", result.stderr)
            # A leftover claim in the environment doesn't get in.
            claim = f"{os.path.join(self.locks, f'kuvo-code-heavy-mac-{os.getuid()}.lock')}:1"
            result = subprocess.run([HEAVY, "mac", "true"], env=dict(env, KUVO_HEAVY_WAIT="0", KUVO_HEAVY_HELD=claim), timeout=30)
            self.assertEqual(result.returncode, WAITS)
        finally:
            mac.let_go()
        self.assertEqual(subprocess.run([HEAVY, "mac", "true"], env=dict(env, KUVO_HEAVY_WAIT="0"), timeout=30).returncode, 0)

    def test_a_busy_mac_holds_a_job_back(self):
        code, said = self.run_heavy("box", "true", KUVO_HEAVY_LOAD="-1")
        self.assertEqual(code, WAITS)
        self.assertIn("The Mac is busy", said)
        self.assertEqual(self.run_heavy("box", "true", KUVO_HEAVY_LOAD="1000")[0], 0)

    def test_unless_asked_a_job_waits_for_neither_the_load_nor_a_share_of_memory(self):
        """By default only thrashing holds a job back (a
        swap rate it can't reach here, and pressure that isn't critical)."""
        level = subprocess.run(["sysctl", "-n", "kern.memorystatus_vm_pressure_level"], capture_output=True, text=True).stdout.strip()
        if level == "4":
            self.skipTest("this Mac's memory pressure is critical")
        env = {k: v for k, v in self.env.items() if k not in ("KUVO_HEAVY_LOAD", "KUVO_HEAVY_MEMORY")}
        result = subprocess.run([HEAVY, "box", "true"], env=dict(env, KUVO_HEAVY_WAIT="0", KUVO_HEAVY_SWAP="999999"), capture_output=True, text=True, timeout=30)
        self.assertEqual((result.returncode, result.stderr), (0, ""))

    def test_a_job_waiting_for_room_holds_up_no_one_in_its_lane(self):
        """It waits before it takes its turn: another job of its kind gets the lane meanwhile."""
        waiting = subprocess.Popen([HEAVY, "box", "true"], env=dict(self.env, KUVO_HEAVY_LOAD="-1"), stderr=subprocess.PIPE, text=True, start_new_session=True)
        try:
            self.assertTrue(select.select([waiting.stderr], [], [], 30)[0], "it said nothing")
            self.assertIn("Waiting while the Mac is busy", waiting.stderr.readline())
            self.assertFalse(subprocess.run(["lockf", "-ks", "-t", "0", self.lock("box"), "true"]).returncode, "it holds the box lane's lock")
            self.assertEqual(self.run_heavy("box", "true"), (0, ""))
            self.assertIsNone(waiting.poll(), "it started")
        finally:
            os.killpg(waiting.pid, signal.SIGKILL)
            waiting.wait(timeout=30)
            waiting.stderr.close()

    def test_opt_in_low_priority_in_every_way_a_job_starts(self):
        """When requested, whatever way a job starts, its command is run by `taskpolicy -c utility` and `nice -n 20`
        (macOS): stand-ins log what they're asked. (Elsewhere, nice and ionice, the test of the real
        policy sees.)"""
        if sys.platform != "darwin":
            self.skipTest("taskpolicy is macOS's")
        log = os.path.join(self.locks, "policy")
        env = dict(self.env, FAKE_POLICY_LOG=log, KUVO_HEAVY_WAIT="0", KUVO_HEAVY_LOW="1")
        def policies(*command, **more):
            if os.path.exists(log):
                os.remove(log)
            result = subprocess.run(command, env=dict(env, **more), capture_output=True, text=True, timeout=60, stdin=subprocess.DEVNULL, start_new_session=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            return Path(log).read_text().split() if os.path.exists(log) else []
        with self.subTest("normal by default"):
            self.assertEqual(policies(HEAVY, "box", "true", KUVO_HEAVY_LOW="0"), [])
        with self.subTest("a job"):
            self.assertEqual(policies(HEAVY, "box", "true"), UTILITY)
        with self.subTest("each kind"):
            for kind in ("mac", "mac-build"):
                self.assertEqual(policies(HEAVY, kind, "true"), UTILITY, kind)
        with self.subTest("inside another job"):
            self.assertEqual(policies(HEAVY, "box", HEAVY, "box", "true"), UTILITY * 2)
            self.assertEqual(policies(HEAVY, "box", HEAVY, "rust", "true"), UTILITY * 2)
        with self.subTest("the old way (the single lock)"):
            self.assertEqual(policies(HEAVY, "box", "true", KUVO_HEAVY_OLD_UNTIL="20991231"), UTILITY)
        with self.subTest("under a lock of an older script"):
            self.assertEqual(policies("lockf", "-k", self.lock("box"), HEAVY, "box", "true"), UTILITY)
        with self.subTest("in a terminal"):
            if os.path.exists(log):
                os.remove(log)
            pid, fd = pty.fork()
            if pid == 0:
                try:
                    os.execve(HEAVY, [HEAVY, "box", "true"], env)
                finally:
                    os._exit(127)
            try:
                while select.select([fd], [], [], 60)[0]:
                    try:
                        if not os.read(fd, 4096):
                            break
                    except OSError:  # the terminal's end: the job is over
                        break
                _, status = os.waitpid(pid, 0)
            finally:
                os.close(fd)
            self.assertEqual(os.waitstatus_to_exitcode(status), 0)
            with open(log) as f:
                self.assertEqual(f.read().split(), UTILITY)

    def test_a_job_runs_at_low_priority_for_real_but_not_in_the_background_policy(self):
        """The policy the job's own children see (the real `taskpolicy` and nice), not a process started
        by hand, which is at the default: nice, and not the background policy, which keeps a job to
        the efficiency cores. A low-priority job gets little CPU on a Mac that's very busy: if it
        hasn't run in two minutes, the test can't say."""
        baseline = subprocess.run(PROBE, capture_output=True, text=True, timeout=120).stdout
        if is_low(baseline):  # run under heavy.sh itself, say
            self.skipTest("this test run is at low priority already")
        env = dict(self.env, PATH=os.environ["PATH"], KUVO_HEAVY_WAIT="0")
        normal = subprocess.run([HEAVY, "box", *PROBE], env=env, capture_output=True, text=True, timeout=120, stdin=subprocess.DEVNULL, start_new_session=True)
        self.assertEqual(normal.returncode, 0, normal.stderr)
        self.assertEqual(normal.stdout.strip(), baseline.strip())
        env["KUVO_HEAVY_LOW"] = "1"
        try:
            result = subprocess.run([HEAVY, "box", *PROBE], env=env, capture_output=True, text=True, timeout=120, stdin=subprocess.DEVNULL, start_new_session=True)
        except subprocess.TimeoutExpired:
            self.skipTest("the Mac is too busy for a job at low priority to run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(is_low(result.stdout), result.stdout)
        self.assertFalse(is_background(result.stdout), result.stdout)

    def test_a_job_that_fails_keeps_its_answer_under_the_lower_priority(self):
        result = subprocess.run([HEAVY, "box", "/bin/sh", "-c", 'echo "$1"; exit 3', "sh", "a b"], env=dict(self.env, KUVO_HEAVY_LOW="1"), capture_output=True, text=True, timeout=60, stdin=subprocess.DEVNULL, start_new_session=True)
        self.assertEqual((result.returncode, result.stdout), (3, "a b\n"))


    # Memory: KUVO_HEAVY_MEMORY=100 makes it short whatever this Mac has (all of it is never
    # available: some is always wired); 0, the tests' own, never.
    def test_a_new_job_waits_while_memory_is_short_and_says_why(self):
        for kind in ("mac", "mac-build", "box", "rust"):
            with self.subTest(kind):
                code, said = self.run_heavy(kind, "true", KUVO_HEAVY_MEMORY="100")
                self.assertEqual(code, WAITS)
                self.assertRegex(said, r"The Mac is short of memory \(swapping \d+ MB a second, pressure \S+, \d+% available\)")
        waiting = subprocess.Popen([HEAVY, "box", "true"], env=dict(self.env, KUVO_HEAVY_MEMORY="100"), stderr=subprocess.PIPE, text=True, start_new_session=True)
        try:
            self.assertTrue(select.select([waiting.stderr], [], [], 30)[0], "it said nothing")
            self.assertIn("Waiting for memory: the Mac is short of it", waiting.stderr.readline())
            self.assertIsNone(waiting.poll(), "it started")
        finally:
            os.killpg(waiting.pid, signal.SIGKILL)
            waiting.wait(timeout=30)
            waiting.stderr.close()

    def test_past_its_time_to_wait_for_memory_a_job_goes(self):
        self.assertEqual(self.run_heavy("box", "true", KUVO_HEAVY_MEMORY="100", KUVO_HEAVY_MEMORY_WAIT_FOR="0")[0], 0)

    def test_the_time_to_wait_for_memory_counts_from_when_any_job_found_it_short(self):
        """A shortage another job found two hours ago is past the time any job waits for it."""
        with open(os.path.join(self.locks, f"kuvo-code-heavy-memory-short-{os.getuid()}"), "w") as since:
            since.write(f"{int(time.time()) - 7200}\n")
        self.assertEqual(self.run_heavy("box", "true", KUVO_HEAVY_MEMORY="100")[0], 0)

    def test_a_job_started_inside_one_already_running_doesnt_wait_for_memory(self):
        code, said = self.run_heavy("box", "/bin/sh", "-c", f'KUVO_HEAVY_MEMORY=100 "{HEAVY}" mac-build true')
        self.assertEqual((code, said), (0, ""))

    def test_a_share_of_memory_that_isnt_one_is_refused(self):
        for given in ("lots", "20%", "1000", "101"):
            with self.subTest(given):
                result = subprocess.run([HEAVY, "box", "true"], env=dict(self.env, KUVO_HEAVY_MEMORY=given), capture_output=True, text=True, timeout=30)
                self.assertEqual(result.returncode, 64)
                self.assertIn("KUVO_HEAVY_MEMORY is a share of memory in percent", result.stderr)

    def script(self, text):
        folder = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, folder, ignore_errors=True)
        path = os.path.join(folder, "heavy.sh")
        with open(path, "w") as f:
            f.write(text)
        os.chmod(path, 0o755)
        return path

    def test_a_copy_that_isnt_the_canonical_one_hands_its_job_to_it(self):
        stand_in = self.script('#!/bin/sh\nfor a in "$@"; do echo "[$a]"; done; echo "$KUVO_HEAVY_HANDED $FROM_CALLER"\n')
        result = subprocess.run([HEAVY, "box", "/bin/sh", "-c", "a b", "c"], env=dict(self.env, KUVO_HEAVY_CANONICAL=stand_in, FROM_CALLER="kept"), capture_output=True, text=True, timeout=30)
        self.assertEqual((result.returncode, result.stdout), (0, "[box]\n[/bin/sh]\n[-c]\n[a b]\n[c]\n1 kept\n"))
        # Asked how it stands, too: one copy says it all.
        result = subprocess.run([HEAVY, "--holds", "mac"], env=dict(self.env, KUVO_HEAVY_CANONICAL=stand_in), capture_output=True, text=True, timeout=30)
        self.assertEqual(result.stdout, "[--holds]\n[mac]\n1 \n")

    def test_the_canonical_copy_runs_the_job_and_what_the_job_starts_is_handed_on_again(self):
        canonical = self.script(Path(HEAVY).read_text())
        env = dict(self.env, KUVO_HEAVY_CANONICAL=canonical)
        said = 'echo "$0 ${KUVO_HEAVY_HANDED-none}"'
        result = subprocess.run([HEAVY, "box", "/bin/sh", "-c", said], env=env, capture_output=True, text=True, timeout=30)
        self.assertEqual((result.returncode, result.stdout), (0, "/bin/sh none\n"))
        # It holds the mac lane, taken by the canonical copy: the lock this copy knows too.
        job = Held([HEAVY, "mac"], env)
        try:
            self.assertEqual(self.run_heavy("mac", "true")[0], WAITS)
        finally:
            job.let_go()

    def test_a_copy_hands_on_its_job_once_and_never_to_itself(self):
        # The canonical copy is this one (by a link, even), missing, or not asked for: it runs.
        folder = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, folder, ignore_errors=True)
        link = os.path.join(folder, "heavy.sh")
        os.symlink(HEAVY, link)
        for canonical in (HEAVY, link, os.path.join(folder, "gone.sh"), ""):
            with self.subTest(canonical=canonical):
                result = subprocess.run([HEAVY, "box", "/bin/sh", "-c", "echo ran"], env=dict(self.env, KUVO_HEAVY_CANONICAL=canonical), capture_output=True, text=True, timeout=30)
                self.assertEqual((result.returncode, result.stdout), (0, "ran\n"))
        # A canonical copy that hands it back (another copy that says some other is canonical): it
        # runs there, and isn't handed on again.
        back = self.script(f'#!/bin/sh\nexec "{HEAVY}" "$@"\n')
        result = subprocess.run([HEAVY, "box", "/bin/sh", "-c", "echo ran"], env=dict(self.env, KUVO_HEAVY_CANONICAL=back), capture_output=True, text=True, timeout=30)
        self.assertEqual((result.returncode, result.stdout), (0, "ran\n"))

    def status(self):
        result = subprocess.run([HEAVY, "status"], env=self.env, capture_output=True, text=True, timeout=60)
        self.assertEqual(result.returncode, 0, result.stderr)
        return {line.split(":", 1)[0]: line for line in result.stdout.splitlines()}

    def older_holder(self, kind="mac"):
        """A slot held as an older copy held it while it waited for room: its lock, and only a
        `sleep` under it."""
        holder = subprocess.Popen(["lockf", "-k", self.lock(kind), "/bin/sh", "-c", "sleep 600; :"], env=self.env, start_new_session=True)
        def stop():
            os.killpg(holder.pid, signal.SIGKILL)
            holder.wait(timeout=30)
        self.addCleanup(stop)
        for _ in range(100):
            if subprocess.run(["lockf", "-ks", "-t", "0", self.lock(kind), "true"]).returncode != 0:
                break
            time.sleep(0.05)
        return holder

    def test_status_says_for_each_lane_who_holds_it_whether_it_runs_and_who_waits(self):
        lanes = self.status()
        self.assertEqual(sorted(lanes), ["box", "lokum", "mac", "mac-build", "observe", "pc", "rust", "rust-box"])
        job = Held([HEAVY, "box"], self.env)
        try:
            self.assertRegex(self.status()["box"], r"^box: slot 1 pid \d+ \(.+\), held \d+s, running \d+s; slot 2 free; slot 3 held back \(load\); slot 4 held back \(load\); none waiting$")
            other = Held([HEAVY, "box"], self.env)
            try:
                self.assertRegex(self.status()["box"], r"^box: slot 1 pid \d+ \(.+\), held \d+s, running \d+s; slot 2 pid \d+ \(.+\), held \d+s, running \d+s; slot 3 held back \(load\); slot 4 held back \(load\); none waiting$")
                waiting = self.queued("box", ["true"])
                self.assertRegex(self.status()["box"], r"; 1 waiting, the longest for \d+s$")
            finally:
                other.let_go()
        finally:
            job.let_go()
        self.assertEqual(waiting.wait(timeout=30), 0)
        self.assertEqual(self.status()["box"], "box: slot 1 free; slot 2 free; slot 3 held back (load); slot 4 held back (load); none waiting")
        holder = self.older_holder("box")
        self.assertRegex(self.status()["box"], rf"^box: slot 1 pid {holder.pid} \(an older heavy.sh\)(, held for [\d:]+)?, not running its command: it waits for room under the lock; slot 2 free; slot 3 held back \(load\); slot 4 held back \(load\); none waiting$")

    def test_those_in_line_say_when_a_slots_holder_hasnt_run_its_command_for_a_while(self):
        holder = self.older_holder()
        waiting = self.queued("mac", ["true"], KUVO_HEAVY_STUCK_AFTER="0")
        self.assertTrue(select.select([waiting.stderr], [], [], 30)[0], "it said nothing")
        said = waiting.stderr.readline()
        self.assertIn("slot 1 of the mac lane has been held for", said)
        self.assertIn(f"without its command running: pid {holder.pid} (an older heavy.sh)", said)

    def test_a_job_given_its_slot_runs_its_command_at_once_whatever_the_mac_says(self):
        """Nothing waits under a lane's lock: a job that got its slot while the Mac was busy and short
        of memory (to it) starts its command at once."""
        busy = dict(self.env, KUVO_HEAVY_LOAD="-1", KUVO_HEAVY_MEMORY="100")
        inside = subprocess.run(["lockf", "-k", self.lock("box"), "/bin/sh", "-c", f'KUVO_HEAVY_HOLDING="{self.lock("box")}:$$" exec "{HEAVY}" box /bin/sh -c "echo ran"'], env=dict(busy, KUVO_HEAVY_WAIT="0"), capture_output=True, text=True, timeout=30)
        self.assertEqual((inside.returncode, inside.stdout), (0, "ran\n"), inside.stderr)

    def test_its_command_runs_with_its_arguments_and_answer(self):
        result = subprocess.run([HEAVY, "box", "/bin/sh", "-c", 'echo "$1"; exit 3', "sh", "a b"], env=self.env, capture_output=True, text=True, timeout=30)
        self.assertEqual((result.returncode, result.stdout), (3, "a b\n"))

    def test_an_unknown_kind_says_how_its_used(self):
        result = subprocess.run([HEAVY, "watch", "true"], env=self.env, capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 64)
        self.assertIn("Usage", result.stderr)

    SEEN = 'printf "%s|%s|%s" "${XCODE_XCCONFIG_FILE-}" "${KUVO_XCODE_CAS_PATH-}" "${KUVO_XCODE_CACHE_SIZE-}"'

    def cache_seen(self, command, store=None, **env):
        """What a job of `command` (heavy.sh and its arguments, before the job's own) sees of the
        compilation cache: its settings file, the store's folder and its size ("" for each it lacks)."""
        if store is None:
            store = tempfile.mkdtemp()
            self.addCleanup(shutil.rmtree, store, ignore_errors=True)
        result = subprocess.run([*command, "/bin/sh", "-c", self.SEEN], env=dict(self.env, **dict(dict(KUVO_XCODE_CACHE="1", KUVO_XCODE_CACHE_DIR=store), **env)), capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        return tuple(result.stdout.split("|")), result.stderr

    SETTINGS = str(Path(HEAVY).with_name("xcode-cache.xcconfig"))

    @unittest.skipUnless(sys.platform == "darwin", "Xcode's lanes build only on a Mac")
    def test_jobs_of_the_xcode_lanes_build_with_the_shared_compilation_cache(self):
        store = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, store, ignore_errors=True)
        for kind in ("mac", "mac-build"):
            self.assertEqual(self.cache_seen([HEAVY, kind], store)[0], (self.SETTINGS, store, "20G"), kind)
        self.assertEqual(self.cache_seen([HEAVY, "mac-build"], store, KUVO_XCODE_CACHE_SIZE="5G")[0], (self.SETTINGS, store, "5G"))
        # On unless asked not to: KUVO_XCODE_CACHE unset or empty.
        self.assertEqual(self.cache_seen([HEAVY, "mac-build"], store, KUVO_XCODE_CACHE="")[0], (self.SETTINGS, store, "20G"))
        # A folder that isn't there yet is made.
        self.assertEqual(self.cache_seen([HEAVY, "mac-build"], os.path.join(store, "new"))[0][1], os.path.join(store, "new"))
        settings = Path(self.SETTINGS).read_text()
        for line in ("COMPILATION_CACHE_ENABLE_CACHING = YES", "COMPILATION_CACHE_CAS_PATH = $(KUVO_XCODE_CAS_PATH:default=", "COMPILATION_CACHE_LIMIT_SIZE = $(KUVO_XCODE_CACHE_SIZE:default=20G)", "SWIFT_ENABLE_PREFIX_MAPPING = YES", "SWIFT_ENABLE_PROJECT_PREFIX_MAPPING = YES", "CLANG_ENABLE_PREFIX_MAPPING = YES", "CLANG_ENABLE_PROJECT_PREFIX_MAPPING = YES", "COMPILER_WORKING_DIRECTORY = $(PROJECT_DIR)",
                     # A checkout under /tmp or /var by its /private/… path too (#562).
                     "SWIFT_OTHER_PREFIX_MAPPINGS = /private/tmp=/^tmp /private/var=/^var", "CLANG_OTHER_PREFIX_MAPPINGS = /private/tmp=/^tmp /private/var=/^var"):
            self.assertIn(line, settings)

    @unittest.skipUnless(sys.platform == "darwin", "Xcode's lanes build only on a Mac")
    def test_a_job_gets_the_canonical_copys_cache_and_one_inside_a_job_keeps_it(self):
        # Handed on from another copy: the canonical one's settings, beside it.
        canonical = self.script(Path(HEAVY).read_text())
        Path(canonical).with_name("xcode-cache.sh").write_text(Path(HEAVY).with_name("xcode-cache.sh").read_text())
        Path(canonical).with_name("xcode-cache.xcconfig").write_text(Path(self.SETTINGS).read_text())
        seen = self.cache_seen([HEAVY, "mac-build"], KUVO_HEAVY_CANONICAL=canonical)[0]
        self.assertEqual(seen[0], str(Path(canonical).with_name("xcode-cache.xcconfig")))
        # Inside a job: the same, and none at all when it says KUVO_XCODE_CACHE=0.
        store = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, store, ignore_errors=True)
        inner = f'"{HEAVY}" mac-build /bin/sh -c \'{self.SEEN}\''
        result = subprocess.run([HEAVY, "mac-build", "/bin/sh", "-c", inner], env=dict(self.env, KUVO_XCODE_CACHE="1", KUVO_XCODE_CACHE_DIR=store), capture_output=True, text=True, timeout=30)
        self.assertEqual(tuple(result.stdout.split("|")), (self.SETTINGS, store, "20G"), result.stderr)
        result = subprocess.run([HEAVY, "mac-build", "/bin/sh", "-c", "KUVO_XCODE_CACHE=0 " + inner], env=dict(self.env, KUVO_XCODE_CACHE="1", KUVO_XCODE_CACHE_DIR=store), capture_output=True, text=True, timeout=30)
        self.assertEqual(tuple(result.stdout.split("|")), ("", "", ""), result.stderr)

    def test_a_job_that_isnt_xcodes_or_asks_not_to_or_has_its_own_settings_gets_no_cache(self):
        none = ("", "", "")
        self.assertEqual(self.cache_seen([HEAVY, "box"])[0], none)
        self.assertEqual(self.cache_seen([HEAVY, "mac-build"], KUVO_XCODE_CACHE="0")[0], none)
        self.assertEqual(self.cache_seen([HEAVY, "mac-build"], CI="true")[0], none)
        own = os.path.join(self.locks, "own.xcconfig")
        Path(own).write_text("A = B\n")
        self.assertEqual(self.cache_seen([HEAVY, "mac-build"], XCODE_XCCONFIG_FILE=own)[0], (own, "", ""))
        for size in ("lots", "0", "20", "0G", "1234567G", "20GB", "5P"):
            with self.subTest(size=size):
                seen, said = self.cache_seen([HEAVY, "mac-build"], KUVO_XCODE_CACHE_SIZE=size)
                self.assertEqual(seen[:2], ("", ""))
                if sys.platform == "darwin":
                    self.assertIn("KUVO_XCODE_CACHE_SIZE is a size like 20G", said)

    @unittest.skipUnless(sys.platform == "darwin", "Xcode's lanes build only on a Mac")
    def test_without_its_settings_or_a_folder_it_can_write_a_job_builds_without_the_cache(self):
        # A copy of heavy.sh alone (no xcode-cache.sh beside it), as some of these tests make.
        alone = self.script(Path(HEAVY).read_text())
        self.assertEqual(self.cache_seen([alone, "mac-build"], KUVO_HEAVY_CANONICAL="")[0], ("", "", ""))
        # Its settings file gone.
        partial = self.script(Path(HEAVY).read_text())
        Path(partial).with_name("xcode-cache.sh").write_text(Path(HEAVY).with_name("xcode-cache.sh").read_text())
        self.assertEqual(self.cache_seen([partial, "mac-build"], KUVO_HEAVY_CANONICAL="")[0], ("", "", ""))
        # A folder it can't write.
        locked = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, locked, ignore_errors=True)
        os.chmod(locked, 0o500)
        self.addCleanup(os.chmod, locked, 0o700)
        self.assertEqual(self.cache_seen([HEAVY, "mac-build"], os.path.join(locked, "store"))[0], ("", "", ""))
        self.assertEqual(self.cache_seen([HEAVY, "mac-build"], locked)[0], ("", "", ""))

    @unittest.skipUnless(sys.platform == "darwin", "Xcode's lanes build only on a Mac")
    def test_a_cache_twice_its_size_says_so(self):
        store = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, store, ignore_errors=True)
        with open(os.path.join(store, "data"), "wb") as f:
            f.write(os.urandom(300 * 1024))
        seen, said = self.cache_seen([HEAVY, "mac-build"], store, KUVO_XCODE_CACHE_SIZE="100K")
        self.assertEqual(seen, (self.SETTINGS, store, "100K"))
        self.assertIn("over twice its 100K", said)
        self.assertNotIn("over twice", self.cache_seen([HEAVY, "mac-build"], store, KUVO_XCODE_CACHE_SIZE="1M")[1])


class StoppingTests(unittest.TestCase):
    """What a job starts ends with it: when the command is over, and when heavy.sh is stopped, any
    way it is. Each test names the pids its own job started and asks about those, never about names."""

    STUBBORN = '(trap "" TERM; exec sleep 300)'  # a child that takes no TERM

    def setUp(self):
        self.locks = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.locks, ignore_errors=True)
        self.env = without_background_priority(dict(clean_environment(), KUVO_HEAVY_DIR=self.locks, KUVO_HEAVY_LOAD="1000", KUVO_HEAVY_MEMORY="0", KUVO_HEAVY_OLD_UNTIL="20000101", KUVO_HEAVY_WAIT="0", KUVO_XCODE_CACHE="0"))
        self.pids = []

    def tearDown(self):
        for pid in self.pids:  # a job's child that a failed test never saw gone
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass

    def gone(self, pid, said):
        """That a child of its own job is gone, and so no longer one to clean up. A process that
        has stopped can stay a moment before it's reaped, and still answers `kill -0`: the kernel
        says when it has exited."""
        queue = select.kqueue()
        try:
            exited = queue.control([select.kevent(pid, select.KQ_FILTER_PROC, select.KQ_EV_ADD | select.KQ_EV_ONESHOT, select.KQ_NOTE_EXIT)], 1, 10)
        except ProcessLookupError:  # reaped already
            exited = True
        finally:
            queue.close()
        self.assertTrue(exited, said)
        self.pids.remove(pid)

    def fresh(self):
        self.folder = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.folder, ignore_errors=True)
        os.mkfifo(os.path.join(self.folder, "ready"))

    def over(self, process):
        """Waits until all of the job is over. The job's whole tree shares the pipe its output goes
        through, so it reaches its end once the helper, the command and everything the command
        started have stopped (stopping the helper's `lockf` ends that one at once, and the rest a
        moment later, which the lock can't tell: it's let go as `lockf` ends)."""
        while True:
            self.assertTrue(select.select([process.stdout], [], [], 30)[0], "the job didn't end")
            if not os.read(process.stdout.fileno(), 4096):
                process.stdout.close()
                return

    def ready(self, process):
        """Waits on the job's own say that its command started (it writes `ready` once its child
        runs). Waiting isn't timed: a busy Mac may take minutes to start the command. The long limit
        is only a backstop, and the job ending first fails at once instead of waiting it out."""
        fd = os.open(os.path.join(self.folder, "ready"), os.O_RDWR)  # doesn't wait for a writer
        try:
            deadline = time.monotonic() + 300
            while True:
                remaining = max(0.0, deadline - time.monotonic())
                readable = select.select([fd, process.stdout], [], [], remaining)[0]
                if fd in readable:
                    return
                if process.stdout in readable:
                    if not os.read(process.stdout.fileno(), 4096):
                        process.wait(timeout=30)
                        self.fail(f"the job didn't start: it ended with {process.returncode}")
                    continue
                if remaining == 0:
                    self.fail("the job didn't start")
        finally:
            os.close(fd)

    def child(self, name):
        with open(os.path.join(self.folder, name)) as f:
            pid = int(f.read())
        self.pids.append(pid)
        return pid

    def start(self, job, kind="box", env=None, child="sleep 300", stderr=None):
        """Runs `job` (shell) under heavy.sh once it has started a child of its own (`child`, which
        sleeps) and said so. Returns the process and the child's pid."""
        self.fresh()  # folders of their own for each job: one job's leftovers aren't the next one's
        ready, pidfile = (os.path.join(self.folder, name) for name in ("ready", "pid"))
        script = f'{child} & echo $! > "{pidfile}"; echo "${{KUVO_HEAVY_SLOT-}}" > "{self.folder}/slot"; echo yes > "{ready}"; {job}'
        process = self.run_job(["/bin/sh", "-c", script], kind, env, stderr)
        self.ready(process)
        return process, self.child("pid")

    def run_job(self, command, kind="box", env=None, stderr=None):
        """In a session of its own, as a harness runs a command, and not under a shell's `&`."""
        return subprocess.Popen([HEAVY, kind, *command], env=env or self.env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=stderr, start_new_session=True,
                                preexec_fn=lambda: signal.signal(signal.SIGINT, signal.SIG_DFL))

    def test_stopping_it_stops_what_its_command_started(self):
        """Stopped as its caller does: by the pid it started (`lockf` is that process, and ends at
        once; the job finds out and stops its command's group), or the whole group of the call."""
        for how, name, sig in (("pid", "TERM", signal.SIGTERM), ("pid", "HUP", signal.SIGHUP), ("group", "TERM", signal.SIGTERM), ("group", "INT", signal.SIGINT), ("group", "HUP", signal.SIGHUP), ("group", "KILL", signal.SIGKILL), ("pid", "KILL", signal.SIGKILL)):
            with self.subTest(f"{name} to its {how}"):
                process, child = self.start("wait")
                if how == "pid":
                    process.send_signal(sig)
                else:
                    os.killpg(process.pid, sig)
                process.wait(timeout=30)
                self.over(process)
                self.gone(child, "its command's child is still running")

    def test_cargo_lock_serializes_worktrees_and_releases_on_cancellation(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            first_checkout = root / "first"
            second_checkout = root / "second"
            first_checkout.mkdir()
            second_checkout.mkdir()
            cargo = root / "cargo"
            cargo.write_text(
                '#!/bin/sh\n'
                'case "$1" in\n'
                '  build) trap "" TERM; echo "$$"; exec sleep 300 ;;\n'
                '  test) if kill -0 "$2" 2>/dev/null; then exit 9; fi; pwd -P ;;\n'
                '  *) exit 2 ;;\n'
                'esac\n'
            )
            cargo.chmod(0o755)
            # Model a worktree that has the Rust lane while its canonical copy still predates it.
            old_canonical = root / "heavy.sh"
            old_canonical.write_text("#!/bin/sh\nexit 64\n")
            env = dict(self.env, HOME=folder, PATH=folder + os.pathsep + self.env["PATH"],
                       KUVO_HEAVY_CANONICAL=str(old_canonical))
            # Sessions can give Cargo a terminal and still cancel by the wrapper's PID.
            master, terminal = pty.openpty()
            self.addCleanup(os.close, master)
            try:
                first = subprocess.Popen([CARGO_LOCKED, "build"], cwd=first_checkout, env=env,
                                         stdin=terminal, stdout=subprocess.PIPE, start_new_session=True)
            finally:
                os.close(terminal)
            try:
                self.assertTrue(select.select([first.stdout], [], [], 30)[0], "Cargo did not start")
                cargo_pid = int(first.stdout.readline())
                self.pids.append(cargo_pid)
                test = [CARGO_LOCKED, "test", str(cargo_pid)]
                blocked = subprocess.run(test, cwd=second_checkout, env=env, capture_output=True, timeout=30)
                self.assertEqual(blocked.returncode, WAITS, blocked.stderr)
                with subprocess.Popen(test, cwd=second_checkout, env=dict(env, KUVO_HEAVY_WAIT="1"),
                                      stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                      text=True, start_new_session=True) as second:
                    try:
                        self.assertTrue(select.select([second.stderr], [], [], 30)[0], "Cargo did not queue")
                        self.assertIn("Waiting for another rust job", second.stderr.readline())
                        first.terminate()
                        first.wait(timeout=30)
                        stdout, stderr = second.communicate(timeout=30)
                        self.assertEqual(second.returncode, 0, stderr)
                        self.assertEqual(stdout.strip(), str(second_checkout.resolve()))
                        self.gone(cargo_pid, "cancelled Cargo is still running")
                    finally:
                        if second.poll() is None:
                            second.terminate()
            finally:
                if first.poll() is None:
                    first.terminate()
                first.wait(timeout=30)
                self.over(first)

    def test_what_its_command_left_running_ends_with_it(self):
        process, child = self.start("exit 0")
        self.assertEqual(process.wait(timeout=30), 0)
        self.over(process)
        self.gone(child, "a background child of a finished command is still running")

    def test_a_child_that_takes_no_term_is_killed_in_the_end(self):
        process, child = self.start("wait", child=self.STUBBORN)
        process.send_signal(signal.SIGTERM)
        process.wait(timeout=30)
        self.over(process)
        self.gone(child, "a child that ignores TERM is still running")

    def test_its_commands_answer_passes_through(self):
        for code in (0, 3, 70):
            with self.subTest(code):
                process, child = self.start(f"exit {code}")
                self.assertEqual(process.wait(timeout=30), code)
                self.over(process)
                self.gone(child, "a background child of a finished command is still running")

    def test_a_job_started_inside_another_ends_with_it_too(self):
        """One job starts another in a different lane through heavy.sh. Stopped, both
        jobs' children end, one that takes no TERM too (the outer helper doesn't wait for it)."""
        self.fresh()
        ready, inner_pid = (os.path.join(self.folder, name) for name in ("ready", "inner"))
        inner = f"{self.STUBBORN} & echo $! > '{inner_pid}'; echo yes > '{ready}'; wait"
        process = self.run_job(["/bin/sh", "-c", f'"{HEAVY}" rust /bin/sh -c {shlex.quote(inner)}'])
        self.ready(process)
        inner_child = self.child("inner")
        process.send_signal(signal.SIGTERM)
        process.wait(timeout=30)
        self.over(process)
        self.gone(inner_child, "the inner job's child is still running")

    def test_a_job_on_the_second_mac_build_slot_ends_with_its_command_too(self):
        """Slot 1 is taken, so the job is on slot 2: stopped, any way, its command's child ends."""
        first, _ = self.start("wait", kind="mac-build")
        try:
            for how, sig in (("pid", signal.SIGTERM), ("group", signal.SIGINT), ("group", signal.SIGKILL)):
                with self.subTest(f"{sig.name} to its {how}"):
                    process, child = self.start("wait", kind="mac-build")
                    with open(os.path.join(self.folder, "slot")) as f:
                        self.assertEqual(f.read().strip(), "2")
                    if how == "pid":
                        process.send_signal(sig)
                    else:
                        os.killpg(process.pid, sig)
                    process.wait(timeout=30)
                    self.over(process)
                    self.gone(child, "its command's child is still running")
        finally:
            first.send_signal(signal.SIGTERM)
            first.wait(timeout=30)
            self.over(first)

    def test_a_job_past_its_time_limit_is_stopped_and_says_what_was_running(self):
        """A job that hangs (here, one waiting for good on a child that takes no TERM) is stopped
        once its time is up, all of it, and its turn is free again: it can't hold its kind for hours.
        (The job never ends by itself, so only its limit ends it; five seconds is plenty for it to
        start its child and say so, which takes milliseconds.)"""
        env = dict(self.env, KUVO_HEAVY_LIMIT="5s")
        process, child = self.start("wait", env=env, child=self.STUBBORN, stderr=subprocess.PIPE)
        self.assertEqual(process.wait(timeout=30), 124)
        said = process.stderr.read().decode()
        process.stderr.close()
        self.over(process)
        self.gone(child, "a child of a job past its time limit is still running")
        self.assertIn("this box job ran past its time limit (5s) and was stopped: /bin/sh -c", said)
        self.assertIn("KUVO_HEAVY_LIMIT", said)
        free = subprocess.run([HEAVY, "box", "true"], env=self.env, capture_output=True, timeout=30)
        self.assertEqual(free.returncode, 0, "its turn is still held")
        self.assertEqual(self.left_in(process), [], "something of the helper is still running")

    def left_in(self, process):
        """What's still running in the session the job was started in (the helper's watcher, a
        command's child): by session, never by name."""
        left = []
        for line in subprocess.run(["ps", "-axo", "pid="], capture_output=True, text=True).stdout.split():
            try:
                if os.getsid(int(line)) == process.pid:
                    left.append(int(line))
            except (ProcessLookupError, PermissionError):
                pass
        return left

    def test_a_job_within_its_limit_ends_as_it_would_have(self):
        """With a limit, a job that ends in time keeps its own answer and leaves nothing behind: not
        its command's child, nor the helper's watcher, which keeps the limit."""
        env = dict(self.env, KUVO_HEAVY_LIMIT="2h")
        process, child = self.start("exit 7", env=env)
        self.assertEqual(process.wait(timeout=30), 7)
        self.over(process)
        self.gone(child, "a background child of a finished command is still running")
        self.assertEqual(self.left_in(process), [], "something of the helper is still running")

    def test_a_limit_is_read_in_base_ten_whatever_zeros_lead_it(self):
        for given in ("08m", "010", "0", "009s"):
            with self.subTest(given):
                result = subprocess.run([HEAVY, "box", "true"], env=dict(self.env, KUVO_HEAVY_LIMIT=given), capture_output=True, text=True, timeout=30)
                self.assertEqual((result.returncode, result.stderr), (0, ""))

    def test_a_limit_that_isnt_a_time_is_refused(self):
        for given in ("soon", "1.5m", "5ms", "m", "1234567m"):
            with self.subTest(given):
                result = subprocess.run([HEAVY, "box", "true"], env=dict(self.env, KUVO_HEAVY_LIMIT=given), capture_output=True, text=True, timeout=30)
                self.assertEqual(result.returncode, 64)
                self.assertIn("KUVO_HEAVY_LIMIT is a time like 90m", result.stderr)

    def test_the_old_way_lock_changes_nothing(self):
        env = dict(self.env, KUVO_HEAVY_OLD_UNTIL="20991231")
        process, child = self.start("wait", env=env)
        process.send_signal(signal.SIGTERM)
        process.wait(timeout=30)
        self.over(process)
        self.gone(child, "its command's child is still running")


@unittest.skipUnless(sys.platform == "darwin", "shared Cargo cache is for Mac development")
class SharedCargoTests(unittest.TestCase):
    @contextmanager
    def checkouts(self):
        # Real Cargo, with tiny projects and a dependency that has the same source
        # location in each checkout (like a registry or git dependency).
        toolchain = subprocess.run(["rustup", "which", "cargo"],
                                   cwd=Path(HEAVY).parent.parent / "box",
                                   capture_output=True, text=True) if shutil.which("rustup") else None
        if toolchain is None or toolchain.returncode != 0:
            cargo = shutil.which("cargo")
            if not cargo or not shutil.which("rustc"):
                self.skipTest("Rust toolchain unavailable")
        else:
            cargo = toolchain.stdout.strip()
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder).resolve()
            home = root / "home"
            home.mkdir()
            env = {k: v for k, v in clean_environment().items()
                   if not k.startswith(("CARGO_", "RUST", "KUVO_"))}
            env.update(HOME=str(home), CARGO_HOME=str(home / ".cargo"),
                       PATH=str(Path(cargo).parent) + os.pathsep + env["PATH"],
                       KUVO_HEAVY_CANONICAL="", KUVO_HEAVY_DIR=str(home),
                       KUVO_HEAVY_MEMORY="0", KUVO_XCODE_CACHE="0")
            common = root / "common"
            common.mkdir()
            (common / "src").mkdir()
            (common / "Cargo.toml").write_text('[package]\nname="common"\nversion="0.1.0"\nedition="2024"\n')
            (common / "src/lib.rs").write_text('pub fn value() -> u8 { 42 }\n')
            for name in ("a", "b"):
                checkout = root / name
                scripts = checkout / "scripts"
                scripts.mkdir(parents=True)
                for script in ("heavy.sh", "cargo-box.sh", "cargo-locked.sh", "cargo-worktree.sh", "compile-limit.sh", "cargo-tests.mjs", "rustc-worktree.sh", "sccache-server.sh"):
                    shutil.copy2(Path(HEAVY).with_name(script), scripts / script)
                for workspace in ("box", "gpui"):
                    project = checkout / workspace
                    (project / "src").mkdir(parents=True)
                    (project / "Cargo.toml").write_text(
                        '[package]\nname="probe"\nversion="0.1.0"\nedition="2024"\n'
                        '[dependencies]\ncommon={path="../../common"}\n')
                    (project / "src/main.rs").write_text(
                        'fn main() { println!("{} {} %s", env!("CARGO_MANIFEST_DIR"), common::value()); }\n' % name)
                    (project / "build.rs").write_text(
                        'fn main() { println!("cargo:rustc-env=HAS_DEBUG_INFO={}", std::env::var("DEBUG").unwrap()); }\n')
                    (project / "tests").mkdir()
                    (project / "tests/identity.rs").write_text(
                        'use std::{path::Path, process::Command};\n'
                        '#[test] fn this_checkout() {\n'
                        ' assert!(cfg!(debug_assertions));\n'
                        ' assert_eq!(env!("HAS_DEBUG_INFO"), std::env::var("EXPECTED_DEBUG").unwrap());\n'
                        ' let manifest = env!("CARGO_MANIFEST_DIR");\n'
                        ' assert_eq!(Path::new(manifest), std::env::current_dir().unwrap());\n'
                        ' let bin = env!("CARGO_BIN_EXE_probe");\n'
                        ' assert_eq!(Path::new(bin), Path::new(manifest).join("target/debug/probe"));\n'
                        ' let output = Command::new(bin).output().unwrap();\n'
                        ' assert!(output.status.success());\n'
                        ' assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), '
                        ' format!("{} 42 %s", manifest));\n' % name +
                        '}\n')

            yield root, env

    def test_parallel_box_build_reuses_dependencies_then_its_own_fresh_program(self):
        with self.checkouts() as (root, env):
            # Control the measurements, but let real Cargo judge the fingerprints.
            for name, body in (("sysctl", 'printf "12\\n76\\n1\\n{ 5 0 0 }\\n"'), ("df", 'echo "disk 0 0 64000000"')):
                tool = root / name
                tool.write_text("#!/bin/sh\n" + body + "\n")
                tool.chmod(0o755)
            env.update(PATH=str(root) + os.pathsep + env["PATH"], KUVO_HEAVY_WAIT="0")
            a, b = (root / name / "box" for name in ("a", "b"))
            def build(project):
                result = subprocess.run([project.parent / "scripts/cargo-box.sh", "build", "--offline", "-v"],
                                        cwd=project, env=env, text=True, capture_output=True, timeout=45)
                self.assertEqual(result.returncode, 0, result.stderr)
                return result.stderr
            build(a)
            build(a)  # seed the other slots from the populated cache
            # An independent writer on slot one.
            cargo = root / "fake" / "cargo"
            cargo.parent.mkdir()
            cargo.write_text('#!/bin/sh\nshift 3\nexec "$@"\n')
            cargo.chmod(0o755)
            owner = Held([HEAVY, "rust-box", str(cargo), "build", "--target-dir", str(a / "target")], env)
            try:
                alternate = build(b)
                self.assertIn("Fresh common", alternate)
                self.assertIn("heavy-rust-box-2", alternate)
            finally:
                owner.let_go()
            self.assertIn("Fresh probe", build(b))
            (b / "src/main.rs").write_text('fn main() { println!("new"); }\n')
            self.assertIn("Compiling probe", build(b))
            self.assertEqual(subprocess.check_output([b / "target/debug/probe"], text=True), "new\n")

    def test_test_binaries_outlive_their_compile_slot(self):
        with self.checkouts() as (root, env), socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen()
            listener.settimeout(30)
            for workspace, wrapper in (("box", "cargo-box.sh"), ("gpui", "cargo-locked.sh")):
                def command(name):
                    project = root / name / workspace
                    (project / "tests/slot.rs").write_text(r'''
use std::{env, io::{Read, Write}, net::TcpStream, path::Path};
#[test] fn selected() {
    let mut peer = TcpStream::connect(env::var("KUVO_TEST_LISTENER").unwrap()).unwrap();
    writeln!(peer, "{}", env::current_exe().unwrap().display()).unwrap();
    peer.read_exact(&mut [0]).unwrap();
    assert_eq!(env::current_dir().unwrap(), Path::new(env!("CARGO_MANIFEST_DIR")));
    assert_eq!(env::var("CARGO_MANIFEST_DIR").unwrap(), env!("CARGO_MANIFEST_DIR"));
    assert_eq!(env::var("HAS_DEBUG_INFO").unwrap(), env!("HAS_DEBUG_INFO"));
    assert!(env::var("RUST_TEST_THREADS").is_ok());
    assert!(!env::temp_dir().to_string_lossy().contains(".kuvo-code/"));
    if env!("CARGO_MANIFEST_DIR").ends_with("/box") { assert!(env::var_os("KUVO_WAKES").is_none()); }
    assert!(env::current_exe().unwrap().exists());
}
#[test] fn unselected() { panic!("filtered out") }
''')
                    # One names its test file and the other doesn't: neither may keep the slot.
                    target = ["--test", "slot"] if name == "a" else []
                    return dict(args=[project.parent / "scripts" / wrapper, "test", "--offline",
                                      "-p", "probe", *target, "selected", "--", "--exact"],
                                cwd=project, env=dict(env, KUVO_HEAVY_TIGHT="101", KUVO_WAKES="private",
                                TMPDIR=str(root / ".kuvo-code/tmp"), KUVO_TEST_LISTENER=f"127.0.0.1:{listener.getsockname()[1]}"),
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)

                (root / ".kuvo-code/tmp").mkdir(parents=True, exist_ok=True)
                with self.subTest(workspace=workspace), ExitStack() as stack:
                    jobs = []
                    for name in ("a", "b"):
                        options = command(name)
                        job = stack.enter_context(subprocess.Popen(**options))
                        peer = stack.enter_context(listener.accept()[0])
                        with peer.makefile("r") as reply:
                            binary = Path(reply.readline().strip())
                        lane = "rust-box" if workspace == "box" else "rust"
                        free = subprocess.run([HEAVY, lane, "true"], env=dict(env, KUVO_HEAVY_WAIT="0"))
                        self.assertEqual(free.returncode, 0, "a running test still holds the compile slot")
                        jobs.append((job, peer, binary))
                    for job, peer, binary in reversed(jobs):
                        peer.sendall(b"x")
                        output = job.communicate(timeout=30)[0]
                        self.assertEqual(job.returncode, 0, output)
                        self.assertIn("test selected ... ok", output)
                        self.assertFalse(binary.exists(), binary)
                    options["args"][-3] = "unselected"
                    failed = subprocess.run(**options, timeout=30)
                    self.assertEqual(failed.returncode, 101, failed.stdout)
                    self.assertIn("test unselected ... FAILED", failed.stdout)

    def test_nextest_archive_is_built_in_the_lane_and_executed_outside(self):
        with self.checkouts() as (root, env):
            # nextest is an optional external tool. Use real Cargo subcommand
            # dispatch and have the stand-in check which slot it is given.
            tool = root / "cargo-nextest"
            tool.write_text("""#!/bin/sh
set -eu
[ "$1" = nextest ] && [ "$3" = --archive-file ] || exit 11
archive=$4
echo "$archive" > "$KUVO_TEST_PATH"
case "$2" in
archive)
    "$KUVO_TEST_HEAVY" --holds rust-box || exit 12
    shift 4
    [ "$*" = "-p probe --features fixture --test slot" ] || exit 13
    echo built > "$archive"
    ;;
run)
    if "$KUVO_TEST_HEAVY" --holds rust-box; then exit 14; fi
    [ "$(cat "$archive")" = built ] || exit 15
    shift 4
    [ "$*" = "-E test(selected) -- --exact" ] || exit 16
    [ -n "$NEXTEST_TEST_THREADS" ] || exit 17
    echo selected
    exit 100
    ;;
*) exit 18 ;;
esac
""")
            tool.chmod(0o755)
            record = root / "archive-path"
            result = subprocess.run([root / "a/scripts/cargo-box.sh", "nextest", "run", "-p", "probe",
                                     "--features", "fixture", "--test", "slot", "-E", "test(selected)", "--", "--exact"],
                                    env=dict(env, PATH=str(root) + os.pathsep + env["PATH"], KUVO_HEAVY_TIGHT="101",
                                             KUVO_TEST_HEAVY=HEAVY, KUVO_TEST_PATH=str(record)),
                                    text=True, capture_output=True, timeout=60)
            self.assertEqual(result.returncode, 100, result.stderr)
            self.assertIn("selected", result.stdout)
            self.assertFalse(Path(record.read_text().strip()).exists())

    def test_worktrees_share_dependencies_but_keep_their_own_binaries(self):
        with self.checkouts() as (root, env):
            home = root / "home"
            for workspace, lane, wrapper in (("box", "rust-box", "cargo-box.sh"),
                                              ("gpui", "rust", "cargo-locked.sh")):
                with self.subTest(lane=lane):
                    a, b = (root / name / workspace for name in ("a", "b"))
                    cache = home / ".kuvo-code/build" / lane

                    def cargo(project, *args, **more):
                        result = subprocess.run([project.parent / "scripts" / wrapper, *args],
                                                cwd=project, env=dict(env, **more),
                                                capture_output=True, text=True, timeout=120)
                        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
                        self.assertNotIn("stripping debug info with `rust-objcopy` failed", result.stderr)
                        return result.stderr

                    def said(project):
                        return subprocess.check_output([project / "target/debug/probe"], text=True).strip()

                    cargo(a, "build", "--offline", "-v")
                    self.assertTrue(cache.is_dir(), "the shared build cache was not created")
                    self.assertEqual(said(a), f"{a} 42 a")
                    second = cargo(b, "build", "--offline", "-v")
                    self.assertIn("Fresh common", second)
                    self.assertEqual(said(b), f"{b} 42 b")
                    self.assertEqual(said(a), f"{a} 42 a")
                    # Sessions delete their own target between builds. Cargo must
                    # restore the right binary without rebuilding the other checkout.
                    shutil.rmtree(a / "target")
                    third = cargo(a, "build", "--offline", "-v")
                    self.assertIn("Fresh common", third)
                    self.assertIn("Fresh probe", third)
                    self.assertEqual(said(a), f"{a} 42 a")
                    self.assertEqual(said(b), f"{b} 42 b")
                    cargo(a, "test", "--offline", "--test", "identity", EXPECTED_DEBUG="false")
                    cargo(b, "test", "--offline", "--test", "identity", EXPECTED_DEBUG="false")
                    cargo(a, "test", "--offline", "--test", "identity",
                          CARGO_PROFILE_DEV_DEBUG="2", EXPECTED_DEBUG="true")
                    # Direct Cargo and release/explicit destinations are still local.
                    subprocess.run(["cargo", "build", "--offline"], cwd=a, env=env,
                                   check=True, capture_output=True, timeout=120)
                    self.assertEqual(said(a), f"{a} 42 a")
                    # The probe checks which checkout a release binary comes from, not stripping.
                    # The Mini's pinned 1.98.1 rust-objcopy can't load its libLLVM.
                    cargo(b, "build", "--offline", "--release", CARGO_PROFILE_RELEASE_STRIP="none")
                    self.assertTrue((b / "target/release/probe").is_file())
                    self.assertFalse((cache / "release").exists())
                    explicit = root / f"explicit-{lane}"
                    cargo(b, "build", "--offline", "--target-dir", str(explicit))
                    self.assertTrue((explicit / "debug/probe").is_file())
                    self.assertEqual(said(b), f"{b} 42 b")
                    cargo(b, "test", "--offline", "--test", "identity",
                          KUVO_SHARED_CARGO="0", EXPECTED_DEBUG="true")
                    self.assertTrue((b / "target/debug/deps").is_dir())


# Stands in for a lint that never ends: it takes processor time, and HOLDS MB of memory.
RUNAWAY = f"""#!{sys.executable}
import os
held = bytearray(os.urandom(1 << 20)) * int(os.environ.get("HOLDS", "1"))
while True:
    pass
"""
CRATE = "rustc --crate-name kuvo_probe src/lib.rs -C extra-filename=-1f --out-dir"


class CompileLimitTests(unittest.TestCase):
    """compile-limit.sh ends one crate's compile or lint past its limit, names the crate, and leaves
    the rest of the command as it is."""

    def setUp(self):
        self.folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.folder, ignore_errors=True)
        self.lint = self.folder / "clippy-driver"
        self.lint.write_text(RUNAWAY)
        self.lint.chmod(0o755)
        self.env = dict({k: v for k, v in clean_environment().items() if not k.startswith("KUVO_COMPILE_")})

    def run_limited(self, script, *args, **env):
        return subprocess.run([str(Path(HEAVY).with_name("compile-limit.sh")), "/bin/sh", "-c", script, *args],
                              env=dict(self.env, **env), capture_output=True, text=True, timeout=60)

    def test_a_lint_past_its_time_or_memory_ends_and_its_crate_is_named(self):
        for limits, why in (({"KUVO_COMPILE_MINUTES": "0.05"}, "of processor time, over the limit of 0.05 min"),
                            ({"KUVO_COMPILE_GB": "0.2", "HOLDS": "400"}, "GB of memory, over the limit of 0.2 GB")):
            with self.subTest(why=why):
                done = self.run_limited(f'"{self.lint}" {CRATE} "{self.folder}"; echo "answer $?"; exit 7', **limits)
                self.assertEqual((done.returncode, done.stdout), (7, f"answer {128 + signal.SIGTERM}\n"))
                self.assertIn("ended the lint of the crate kuvo_probe: it took ", done.stderr)
                self.assertIn(why, done.stderr)

    def test_a_compile_its_cache_server_runs_ends_too_and_anothers_goes_on(self):
        """A compile cache's server isn't started by the command that waits for it: the compile is
        found by its crate, build and folder. Another checkout's, in a folder of its own, isn't."""
        def served(folder):
            process = subprocess.Popen([str(self.lint), *CRATE.split(), folder], env=self.env)
            self.addCleanup(process.wait)
            self.addCleanup(process.kill)
            return process
        ours, other = served("/checkout/a"), served("/checkout/b")
        waits = self.run_limited(f'/bin/sh -c "sleep 10; exit 0" sccache {CRATE} /checkout/a', KUVO_COMPILE_MINUTES="0.05")
        self.assertEqual(ours.wait(timeout=10), -signal.SIGTERM)
        self.assertIn("ended the lint of the crate kuvo_probe", waits.stderr)
        self.assertIsNone(other.poll(), "another checkout's compile was ended")

    def test_a_command_within_its_limits_and_an_optimized_build_are_left_alone(self):
        done = self.run_limited('echo out; echo err >&2; exit 3')
        self.assertEqual((done.returncode, done.stdout, done.stderr), (3, "out\n", "err\n"))
        done = self.run_limited(f'"{self.lint}" {CRATE} x & sleep 7; kill -9 $!', "cargo", "--release", KUVO_COMPILE_MINUTES="0.01")
        self.assertNotIn("ended the", done.stderr)


# Stands in for sccache: its server is a file that holds the TMPDIR it started with, which every
# compile needs. As the real one, a compile starts a server when none runs, and --start-server fails
# when one does.
SCCACHE = r"""#!/bin/sh
echo "$1" >> "$STANDIN/asked"
if [ "$1" = --start-server ]; then
    [ ! -e "$STANDIN/server" ] || { echo "sccache: error: Server startup failed: Address in use" >&2; exit 2; }
    printf %s "$TMPDIR" > "$STANDIN/server"
    exit
fi
[ -e "$STANDIN/server" ] || printf %s "$TMPDIR" > "$STANDIN/server"
[ -d "$(cat "$STANDIN/server")" ] || { echo "sccache: error: Failed to create temp dir" >&2; exit 1; }
"""


class CacheServerTests(unittest.TestCase):
    """The shared sccache server outlives the temporary folder of whoever's build started it. Only
    stand-ins run here: no real Cargo, sccache or shared lock."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory(dir="/tmp")  # (not in Kuvo's, which a test run swaps)
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.sccache = self.root / "tools/sccache"
        for path, text in (
            (self.sccache, SCCACHE),
            (self.root / "bin/cargo", '#!/bin/sh\nprintf %s "$TMPDIR" > "$STANDIN/cargo-tmp"\n'
                                      '[ -n "${NO_WRAPPER-}" ] || "$STANDIN/tools/sccache" rustc\n'),
        ):
            path.parent.mkdir()
            path.write_text(text)
            path.chmod(0o755)
        (self.root / ".cargo").mkdir()
        (self.root / ".cargo/config.toml").write_text(f'[build]\nrustc-wrapper = "{self.sccache}"\n')
        env = {k: v for k, v in clean_environment().items()
               if not k.startswith(("CARGO", "RUST", "SCCACHE", "KUVO_"))}
        self.env = dict(env, HOME=str(self.root), STANDIN=str(self.root), KUVO_HEAVY_CANONICAL="",
                        KUVO_HEAVY_DIR=str(self.root), KUVO_HEAVY_MEMORY="0", KUVO_SHARED_CARGO="0",
                        PATH=str(self.root / "bin") + os.pathsep + env["PATH"])

    def build(self, command, **more):
        """Runs a build from a session whose temporary folder goes once it's over."""
        with tempfile.TemporaryDirectory(dir=self.root) as session:
            result = subprocess.run(command, cwd=Path(HEAVY).parent.parent / "gpui", env=dict(self.env, TMPDIR=session, **more),
                                    stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((self.root / "cargo-tmp").read_text(), session, "the build lost its own TMPDIR")

    def test_a_server_a_build_starts_works_after_its_session_is_gone(self):
        app = Path(HEAVY).with_name("build-mac-program.sh").read_text()
        # The app's own build step: what it runs in the rust lane, up to where Cargo has built.
        step = app.split("heavy.sh rust sh -ec '", 1)[1].split("    target=", 1)[0] + "cargo build --release"
        for name, command in (
            ("box build", [Path(HEAVY).with_name("cargo-box.sh"), "build"]),
            ("app check", [CARGO_LOCKED, "check"]),
            ("app tests", [CARGO_LOCKED, "test"]),
            ("clippy", [CARGO_LOCKED, "clippy"]),
            ("release build", [Path(HEAVY).with_name("cargo-box.sh"), "build", "--release"]),
            ("app release", ["/bin/sh", "-ec", step]),
        ):
            with self.subTest(name):
                (self.root / "server").unlink(missing_ok=True)
                self.build(command)
                self.assertTrue(Path((self.root / "server").read_text()).is_dir(),
                                "the server kept a temporary folder that's gone")
                self.build(command)

    def test_a_running_server_is_left_as_it_is(self):
        own = self.root / "own"
        own.mkdir()
        (self.root / "server").write_text(str(own))
        self.build([CARGO_LOCKED, "build"])
        self.assertEqual((self.root / "server").read_text(), str(own))
        self.assertEqual((self.root / "asked").read_text().split(), ["--start-server", "rustc"])

    def test_without_sccache_nothing_is_started(self):
        # Turned off for this build, though the settings name it; then not in the settings at all.
        self.build([CARGO_LOCKED, "build"], RUSTC_WRAPPER="", NO_WRAPPER="1")
        (self.root / ".cargo/config.toml").unlink()
        self.build([CARGO_LOCKED, "build"], NO_WRAPPER="1")
        self.assertFalse((self.root / "asked").exists())


if __name__ == "__main__":
    unittest.main()
