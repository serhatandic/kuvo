#!/usr/bin/env python3
"""The kept copy of Sparkle: scripts/sparkle.sh with a small release of its own and a stand-in download.

  python3 scripts/test_sparkle.py
"""
import hashlib
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("sparkle.sh")


@unittest.skipUnless(sys.platform == "darwin", "Sparkle is the Mac app's")
class Kept(unittest.TestCase):
    def setUp(self):
        held = tempfile.TemporaryDirectory(prefix="kuvo sparkle.")
        self.addCleanup(held.cleanup)
        self.root = Path(held.name).resolve()
        release = self.root / "release"
        framework = release / "Sparkle.framework"
        (framework / "Versions/B").mkdir(parents=True)
        (framework / "Versions/B/Sparkle").write_text("the updater")
        (framework / "Versions/Current").symlink_to("B")
        (framework / "Sparkle").symlink_to("Versions/Current/Sparkle")
        (release / "bin").mkdir()
        (release / "bin/sign_update").write_text("#!/bin/sh\n")
        for program in (framework / "Versions/B/Sparkle", release / "bin/sign_update"):
            program.chmod(0o755)
        with tarfile.open(self.root / "sparkle.tar.xz", "w:xz") as packed:
            for entry in release.iterdir():
                packed.add(entry, entry.name)
        pinned = hashlib.sha256((self.root / "sparkle.tar.xz").read_bytes()).hexdigest()
        (self.root / "repo/scripts").mkdir(parents=True)
        self.script = self.root / "repo/scripts/sparkle.sh"
        self.script.write_text(re.sub(r"(?m)^SHA256=.*", f"SHA256={pinned}", SCRIPT.read_text()))
        self.script.chmod(0o755)
        (self.root / "bin").mkdir()
        curl = self.root / "bin/curl"
        curl.write_text(f'#!/bin/sh\necho fetched >> "{self.root}/fetches"\nwhile [ "$1" != -o ]; do shift; done\ncp "{self.root}/sparkle.tar.xz" "$2"\n')
        curl.chmod(0o755)

    def start(self, umask="022"):
        return subprocess.Popen(["/bin/sh", "-c", f'umask {umask}; exec "$0"', self.script], text=True,
                                env={"PATH": f"{self.root}/bin:/usr/bin:/bin", "TMPDIR": str(self.root)},
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    def get(self, umask="022"):
        run = self.start(umask)
        out, err = run.communicate(timeout=30)
        self.assertEqual(run.returncode, 0, err)
        self.assertEqual((Path(out.strip()) / "Sparkle.framework/Sparkle").read_text(), "the updater")
        return Path(out.strip())

    def fetches(self):
        return len((self.root / "fetches").read_text().splitlines())

    def modes(self, kept):
        return {path.stat().st_mode & 0o777 for path in kept.rglob("*")}

    def test_a_good_copy_is_kept_and_any_other_is_fetched_again(self):
        kept = self.get(umask="077")
        self.assertEqual(self.modes(kept), {0o755})
        self.get()
        self.assertEqual(self.fetches(), 1)
        framework = kept / "Sparkle.framework"
        program = framework / "Versions/B/Sparkle"
        spoiled = [
            lambda: framework.chmod(0o700),
            lambda: framework.chmod(0o777),
            lambda: program.chmod(0o644),
            lambda: program.write_text("another updater"),
            lambda: (framework / "added").write_text(""),
            lambda: (kept / "bin/sign_update").unlink(),
            lambda: Path(f"{kept}.unpacked").unlink(),
        ]
        for count, spoil in enumerate(spoiled, 2):
            spoil()
            self.get()
            self.assertEqual(self.modes(kept), {0o755})
            self.assertFalse((framework / "added").exists())
            self.assertEqual(self.fetches(), count)
            self.get()
            self.assertEqual(self.fetches(), count, "a good copy was fetched again")

    def test_builds_that_start_together_share_one_copy(self):
        runs = [self.start() for _ in range(4)]
        kept = {run.communicate(timeout=30)[0].strip() for run in runs}
        self.assertEqual([run.returncode for run in runs], [0] * 4)
        self.assertEqual(len(kept), 1)
        self.assertEqual(self.fetches(), 1)
        self.assertEqual(sorted(path.name for path in Path(kept.pop()).iterdir()), ["Sparkle.framework", "bin"])


if __name__ == "__main__":
    unittest.main()
