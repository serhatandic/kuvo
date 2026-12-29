#!/usr/bin/env python3
"""The largest crates of an optimized build take turns: scripts/rustc-in-turn.sh with a stand-in compiler.

  python3 scripts/test_rustc_in_turn.py
"""
import fcntl
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("rustc-in-turn.sh")
# (Python, not sh: macOS keeps DYLD_ variables from a script of /bin/sh.)
PYTHON = f"#!{os.path.realpath(sys.executable)} -IS\nimport os, sys, time\n"
# Says when it starts, and compiles until told to stop.
RUSTC = PYTHON + """
if sys.argv[1] == "--print":
    print("/toolchain")
    sys.exit()
log, crate = os.environ["LOG"], sys.argv[2]
if "--target" in sys.argv:
    crate += "@" + sys.argv[sys.argv.index("--target") + 1]
with open(log, "a") as out:
    out.write(f"{crate} lib={os.environ.get('DYLD_LIBRARY_PATH')} through={os.environ.get('THROUGH')}\\n")
os.fstat(int(os.environ.get("CARGOS_FILE", 1)))
# (Or until its test is over: one whose wrapper was killed is nobody's.)
while os.path.exists(log) and not os.path.exists(f"{log}.{crate}.done"):
    time.sleep(0.02)
sys.exit(int(os.environ.get("CODE", 0)))
"""
CACHE = PYTHON + 'os.environ["THROUGH"] = "cache"\nos.execv(sys.argv[1], sys.argv[1:])\n'


@unittest.skipUnless(sys.platform == "darwin", "it reads a Mac's memory and libraries")
class InTurn(unittest.TestCase):
    def setUp(self):
        held = tempfile.TemporaryDirectory()
        self.addCleanup(held.cleanup)
        self.folder = Path(held.name)
        self.log = self.folder / "log"
        self.log.touch()
        self.rustc = self.program("rustc", RUSTC)

    def program(self, name, text):
        path = self.folder / name
        path.write_text(text)
        path.chmod(0o755)
        return str(path)

    def compile(self, crate, *arguments, files=(), **env):
        name, _, target = crate.partition("@")
        run = subprocess.Popen([str(SCRIPT), self.rustc, "--crate-name", name, "x.rs", *(["--target", target] if target else []), *arguments],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, pass_fds=files, env={"PATH": "/usr/bin:/bin", "LOG": str(self.log), "KUVO_BIG_TURNS": str(self.folder), "KUVO_MEMORY_GB": "16",
                                    "KUVO_BUILD_ORDER": "first second third", **env})
        self.addCleanup(run.wait, 10)
        self.addCleanup(self.finish, crate)
        return run

    def finish(self, crate):
        (self.folder / f"log.{crate}.done").touch()

    def started(self, count):
        """The crates started, once there are `count` and the others have had time to."""
        for _ in range(250):
            if len(self.log.read_text().splitlines()) >= count:
                break
            subprocess.run(["sleep", "0.02"], check=True)
        subprocess.run(["sleep", "0.5"], check=True)
        return sorted(line.split()[0] for line in self.log.read_text().splitlines())

    def test_two_of_the_largest_at_a_time_and_the_rest_beside_them(self):
        for crate in ("kuvo_agents", "kuvo_services"):
            self.compile(crate)
        self.assertEqual(self.started(2), ["kuvo_agents", "kuvo_services"])
        self.compile("kuvo_work")
        self.compile("serde")
        self.assertEqual(self.started(3), ["kuvo_agents", "kuvo_services", "serde"])
        self.finish("kuvo_agents")
        self.assertEqual(self.started(4), ["kuvo_agents", "kuvo_services", "kuvo_work", "serde"])

    def test_the_mac_app_takes_a_turn_among_the_largest(self):
        self.compile("kuvo_box@first")
        self.compile("kuvo")
        self.assertEqual(self.started(2), ["kuvo", "kuvo_box@first"])
        self.compile("kuvo_work@first")
        self.compile("kuvo_ui")
        self.assertEqual(self.started(3), ["kuvo", "kuvo_box@first", "kuvo_ui"])
        self.finish("kuvo")
        self.assertIn("kuvo_work@first", self.started(4))

    def test_one_final_program_at_a_time_with_one_other_beside_it(self):
        self.compile("kuvo_box")
        self.assertEqual(self.started(1), ["kuvo_box"])
        self.compile("kuvo_box")
        self.assertEqual(self.started(1), ["kuvo_box"])
        self.compile("kuvo_agents")
        self.assertEqual(self.started(2), ["kuvo_agents", "kuvo_box"])
        self.finish("kuvo_box")
        self.assertEqual(self.started(3), ["kuvo_agents", "kuvo_box", "kuvo_box"])

    def test_as_many_final_programs_at_a_time_as_there_is_memory_for(self):
        for memory, together in (("8", 1), ("27", 1), ("28", 2), ("60", 4)):
            with self.subTest(memory=memory):
                self.log.write_text("")
                runs = [self.compile("kuvo_box", KUVO_MEMORY_GB=memory) for _ in range(5)]
                self.assertEqual(len(self.started(together)), together)
                self.finish("kuvo_box")
                self.assertEqual([run.wait(20) for run in runs], [0] * 5)
                self.assertEqual(len(self.started(5)), 5)
                (self.folder / "log.kuvo_box.done").unlink()

    def test_a_waiting_link_goes_first_and_an_earlier_system_before_a_later_one(self):
        self.compile("kuvo_agents@first")
        self.compile("kuvo_work@second")
        self.assertEqual(self.started(2), ["kuvo_agents@first", "kuvo_work@second"])
        # (They come in the wrong order, each once the one before it waits.)
        for count, crate in enumerate(("kuvo_setup@third", "kuvo_services@second", "kuvo_box@second", "kuvo_box@first"), 1):
            self.compile(crate)
            self.waiting(count)
        order = []
        for done in ("kuvo_agents@first", "kuvo_work@second", "kuvo_services@second", "kuvo_box@first", "kuvo_box@second"):
            before = self.started(2 + len(order))
            self.finish(done)
            order += [crate for crate in self.started(3 + len(order)) if crate not in before]
            if len(order) == 4:
                break
        self.assertEqual(order, ["kuvo_box@first", "kuvo_services@second", "kuvo_setup@third", "kuvo_box@second"])

    def waiting(self, count):
        for _ in range(250):
            if len(list(self.folder.glob("wait-*"))) == count:
                return
            subprocess.run(["sleep", "0.02"], check=True)
        self.fail(f"{count} never waited")

    def test_a_turn_ends_with_a_compile_that_was_killed(self):
        killed = [self.compile(crate) for crate in ("kuvo_agents", "kuvo_services")]
        self.started(2)
        for run in killed:
            run.kill()
            run.wait(10)
        self.compile("kuvo_work")
        self.assertIn("kuvo_work", self.started(3))

    def test_a_turn_ends_only_while_nobody_looks_at_the_others(self):
        run = self.compile("kuvo_agents")
        self.started(1)
        with open(self.folder / "guard", "w") as looking:
            fcntl.flock(looking, fcntl.LOCK_EX)
            self.finish("kuvo_agents")
            subprocess.run(["sleep", "0.5"], check=True)
            self.assertEqual(len(list(self.folder.glob("run-large-*"))), 1)
        self.assertEqual(run.wait(10), 0)
        self.assertEqual(list(self.folder.glob("run-large-*")), [])

    def test_the_ones_that_wait_give_up_once_one_failed_and_it_is_named(self):
        record = self.folder / "failed"
        env = {"KUVO_FAILED_COMPILES": str(record)}
        failing = self.compile("kuvo_agents@second", "--json=artifacts", CODE="1", **env)
        going = self.compile("kuvo_services@first", "--json=artifacts", **env)
        self.started(2)
        waits = self.compile("kuvo_box@first", "--json=artifacts", **env)
        self.waiting(1)
        # A build script trying the compiler out is no failure of the build.
        self.finish("probe")
        self.assertEqual(self.compile("probe", CODE="1", **env).wait(10), 1)
        self.assertFalse(record.exists())
        self.finish("kuvo_agents@second")
        self.assertEqual((failing.wait(10), waits.wait(10)), (1, 1))
        self.assertIsNone(going.poll())
        self.assertEqual(record.read_text(), "kuvo_agents for second\n")
        self.assertNotIn("kuvo_box@first", self.started(3))
        self.finish("serde@third")
        self.assertEqual(self.compile("serde@third", "--json=artifacts", CODE="101", **env).wait(10), 101)
        self.assertEqual(record.read_text().splitlines()[1:], ["serde for third"])

    def test_a_compiler_gets_the_files_cargo_keeps_open_for_it(self):
        ours, cargos = os.pipe()
        self.addCleanup(os.close, ours)
        self.addCleanup(os.close, cargos)
        for crate in ("serde", "kuvo_work", "kuvo_box"):
            self.finish(crate)
            self.assertEqual(self.compile(crate, files=(cargos,), CARGOS_FILE=str(cargos)).wait(10), 0)

    def test_the_compilers_answer_library_and_the_cache_get_through(self):
        through = self.program("sccache", CACHE)
        for crate in ("serde", "kuvo_work", "kuvo_box"):
            self.finish(crate)
            self.assertEqual(self.compile(crate, CODE="3", KUVO_RUSTC_NEXT=through).wait(10), 3)
        for line in self.log.read_text().splitlines():
            self.assertEqual(line.split()[1:], ["lib=/toolchain/lib", "through=cache"])


if __name__ == "__main__":
    unittest.main()
