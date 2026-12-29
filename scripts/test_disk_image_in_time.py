"""Run: python3 -m unittest discover -s scripts -p test_disk_image_in_time.py. The images are real, the hangs are stand-ins."""
import os
from pathlib import Path
import platform
import subprocess
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
TOOL = ROOT/"scripts/disk-image-in-time.py"


def runs(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


class InTime(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name).resolve()
        self.image = self.home/"Kuvo.dmg"

    def run_it(self, seconds, script):
        return subprocess.run(["python3", "-I", TOOL, str(seconds), self.image, "sh", "-c", script, "sh", self.home],
                              capture_output=True, text=True, timeout=60)

    def test_a_command_that_ends_is_run_once_and_its_answer_kept(self):
        for status in (0, 3):
            result = self.run_it(30, f'echo tried >> "$1/tries"; echo done; exit {status}')
            self.assertEqual((result.returncode, result.stdout), (status, "done\n"))
        self.assertEqual((self.home/"tries").read_text(), "tried\n" * 2)

    def test_one_that_hangs_is_ended_with_all_it_started_and_tried_once_more(self):
        # (The hang is two processes down, as newfs is under hdiutil.)
        hangs = 'echo tried >> "$1/tries"; if [ "$(wc -l < "$1/tries")" -le %d ]; then sh -c "sleep 300 & echo \\$! >> \\"$1/left\\"; wait"; fi; echo made'
        result = self.run_it(1, hangs % 1)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), [
            "macOS's disk image tool didn't finish Kuvo.dmg in 1 seconds. Trying once more.", "made"])
        (self.home/"tries").unlink()
        began = time.monotonic()
        result = self.run_it(1, hangs % 9)
        self.assertEqual(result.returncode, 124)
        self.assertLess(time.monotonic() - began, 30)
        self.assertIn("in 1 seconds, twice. Run the same command again", result.stderr.splitlines()[-1])
        self.assertEqual((self.home/"tries").read_text(), "tried\n" * 2)
        left = [int(pid) for pid in (self.home/"left").read_text().split()]
        self.assertEqual((len(left), [pid for pid in left if runs(pid)]), (3, []))

    @unittest.skipUnless(platform.system() == "Darwin", "disk images are the Mac's")
    def test_an_image_left_open_by_one_that_hung_is_let_go_of(self):
        (self.home/"files").mkdir()
        (self.home/"files/a").write_text("a")
        mounts = lambda: [line for line in subprocess.run(["mount"], capture_output=True, text=True).stdout.splitlines() if str(self.home) in line]
        # The working copy has dmgbuild's kind of name.
        result = self.run_it(20, 'cd "$1"; [ -e again ] && exit 0; touch again; '
                             'hdiutil create -quiet -srcfolder files .tempabcKuvo.dmg && hdiutil attach -quiet -nobrowse -mountpoint "$1/open" .tempabcKuvo.dmg && ls open && sleep 300')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines()[0], "a", result.stdout + result.stderr)
        self.assertEqual(mounts(), [])


if __name__ == "__main__":
    unittest.main()
