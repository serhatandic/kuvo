"""scripts/build-desktop-pc.sh on this Mac: what it sends the PC, without a PC or a compiler.

  python3 scripts/test_desktop_pc_build.py
"""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("build-desktop-pc.sh")
MADE = ["protocol/vectors/routes/shapes/answers.json", "protocol/vectors/routes/features.json"]


class Generated(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="kuvo-desktop-pc.")
        self.addCleanup(folder.cleanup)
        self.home = Path(folder.name).resolve()
        self.repo = self.home / "repo"
        for name in ["gpui/a", "box/Cargo.toml", "box/Cargo.lock", "box/rust-toolchain.toml", "box/crates/a", "catalog/a",
                     "protocol/gate-required.txt", "LICENSE", "mac/AppIcon.icon/a", "scripts/a"]:
            (self.repo / name).parent.mkdir(parents=True, exist_ok=True)
            (self.repo / name).write_text(name)
        shutil.copy2(SCRIPT, self.repo / "scripts")
        self.program(self.repo / "scripts/build-built.sh", f"""
echo made >> "$HOME/made"
for name in {' '.join(MADE)}; do mkdir -p "$(dirname "$name")"; echo "$name of $(cat gpui/a)" > "$name"; done""")
        # The PC: it keeps what it was sent, and gives an app back.
        self.program(self.home / "pc", 'tar -xzf "$4/source.tar.gz" -C "$HOME/sent"\necho app > "$4/kuvo/$8"')
        (self.home / "sent").mkdir()
        self.env = {"HOME": str(self.home), "PATH": "/usr/bin:/bin", "KUVO_WIN_HOST": "kuvo@test.invalid", "KUVO_HEAVY_SH": str(self.home / "pc")}
        self.git("init", "-q")
        self.commit("one")

    def program(self, path, text):
        path.write_text(f"#!/bin/bash\nset -eu\n{text}\n")
        path.chmod(0o755)

    def git(self, *arguments):
        subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid", *arguments], cwd=self.repo, env=self.env, check=True)

    def commit(self, text):
        (self.repo / "gpui/a").write_text(text)
        self.git("add", ".")
        self.git("commit", "-qm", text)

    def build(self, target, *more):
        return subprocess.run([self.repo / "scripts/build-desktop-pc.sh", "--out", self.home / "out", "--binary-only", "--version", "9.0.0", target, *more],
                              env=self.env, capture_output=True, text=True)

    def sent(self, target, *more):
        run = self.build(target, *more)
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        return [(self.home / "sent" / name).read_text() for name in MADE]

    def made(self):
        return len((self.home / "made").read_text().splitlines())

    def test_the_route_data_of_a_commit_is_made_once_for_all_its_targets(self):
        kept = ["--generated", self.home / "generated"]
        first = self.sent("windows-x64", *kept)
        self.assertEqual(first, [f"{name} of one\n" for name in MADE])
        for target in ["windows-arm64", "linux-x64", "linux-arm64"]:
            shutil.rmtree(self.home / "sent/protocol")
            self.assertEqual(self.sent(target, *kept), first)
        self.assertEqual(self.made(), 1)
        # Another commit's is its own, and without the folder it's made each time.
        self.commit("two")
        self.assertEqual(self.sent("linux-x64", *kept), [f"{name} of two\n" for name in MADE])
        self.sent("linux-x64")
        self.assertEqual(self.made(), 3)

    def test_route_data_that_changed_since_it_was_made_is_refused(self):
        kept = ["--generated", self.home / "generated"]
        self.sent("linux-x64", *kept)
        next((self.home / "generated").glob("*/" + MADE[0])).write_text("other")
        run = self.build("linux-arm64", *kept)
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("isn't as it was made", run.stderr)


if __name__ == "__main__":
    unittest.main()
