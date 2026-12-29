#!/usr/bin/env python3
"""The largest crates of an optimized build take turns: scripts/rustc-in-turn.sh with a stand-in compiler.

  python3 scripts/test_rustc_in_turn.py
"""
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
with open(log, "a") as out:
    out.write(f"{crate} lib={os.environ.get('DYLD_LIBRARY_PATH')} through={os.environ.get('THROUGH')}\\n")
while not os.path.exists(f"{log}.{crate}.done"):
    time.sleep(0.02)
sys.exit(int(os.environ.get("CODE", 0)))
"""
CACHE = PYTHON + 'os.environ["THROUGH"] = "cache"\nos.execv(sys.argv[1], sys.argv[1:])\n'


@unittest.skipUnless(sys.platform == "darwin", "lockf is the Mac's")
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

    def compile(self, crate, **env):
        run = subprocess.Popen([str(SCRIPT), self.rustc, "--crate-name", crate, "x.rs"],
                               env={"PATH": "/usr/bin:/bin", "LOG": str(self.log), "KUVO_BIG_TURNS": str(self.folder), "KUVO_MEMORY_GB": "16", **env})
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

    def test_the_compilers_answer_library_and_the_cache_get_through(self):
        through = self.program("sccache", CACHE)
        for crate in ("serde", "kuvo_work", "kuvo_box"):
            self.finish(crate)
            self.assertEqual(self.compile(crate, CODE="3", KUVO_RUSTC_NEXT=through).wait(10), 3)
        for line in self.log.read_text().splitlines():
            self.assertEqual(line.split()[1:], ["lib=/toolchain/lib", "through=cache"])


if __name__ == "__main__":
    unittest.main()
