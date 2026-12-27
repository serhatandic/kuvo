"""Real packers and archive metadata, with tiny stand-ins for the programs."""
import os
from pathlib import Path
import platform
import subprocess
import tarfile
import tempfile
import unittest
import zipfile

ROOT = Path(__file__).resolve().parents[1]


class ReleaseModes(unittest.TestCase):
    def setUp(self):
        # Give the archive fixtures only the wrong modes each test asks for.
        self.addCleanup(os.umask, os.umask(0o022))
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.home = Path(scratch.name)
        self.env = dict(HOME=scratch.name, TMPDIR=scratch.name, PATH=os.environ["PATH"])

    def test_private_caller_makes_public_packs(self):
        target = "aarch64-unknown-linux-musl"
        for name in ("kuvo", "launcher", "kuvo-install", "kuvo.png"):
            (self.home/name).write_text("fixture")
        for kind, command in [
            ("box", ["scripts/box-release.sh", "--rust-pack", target, self.home/"kuvo", "0.8.0", self.home]),
            ("app", ["node", "scripts/app-pack.mjs", target, "0.8.0", self.home, self.home]),
        ]:
            with self.subTest(kind=kind):
                subprocess.run(command, cwd=ROOT, env=self.env, umask=0o077, check=True, capture_output=True)
                pack = self.home/f"{kind}-0.8.0-{target}.tar.gz"
                self.assertEqual(pack.stat().st_mode & 0o777, 0o644)
                self.check(pack)

    def check(self, path, bad=None):
        result = subprocess.run(["python3", "scripts/release-modes.py", path], cwd=ROOT,
                                env=self.env, text=True, capture_output=True)
        if bad:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(bad, result.stderr)
        else:
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_wrong_tar_modes(self):
        for archive, name, mode in [
            ("Kuvo-linux-aarch64", "kuvo/box-release/box-0.8.0.tar.gz", 0o600),
            ("app-0.8.0-aarch64-unknown-linux-musl", "launcher", 0o644),
            ("box-0.8.0", "./bin/Kuvo Helper.app/Contents/MacOS/Kuvo Helper", 0o700),
            ("box-0.8.0", "./bin/kuvo-start", 0o777),
        ]:
            with self.subTest(name=name):
                path = self.home/(archive+".tar.gz")
                with tarfile.open(path, "w:gz") as packed:
                    entry = tarfile.TarInfo(name)
                    entry.mode = mode
                    packed.addfile(entry)
                self.check(path, name)

    def test_private_bundle_and_zip(self):
        app = self.home/"Kuvo.app"
        app.mkdir(mode=0o700)
        self.check(app, "Kuvo.app")
        archive = self.home/"Kuvo.zip"
        with zipfile.ZipFile(archive, "w") as packed:
            packed.write(app, app.name)
        self.check(archive, "Kuvo.app/")

    def test_links_are_skipped_but_data_cannot_be_executable(self):
        app = self.home/"Kuvo.app"
        app.mkdir()
        (app/"link").symlink_to(self.home)
        self.check(app)
        (app/"Info.plist").touch()
        (app/"Info.plist").chmod(0o755)
        self.check(app, "Info.plist")

    @unittest.skipUnless(platform.system() == "Darwin", "disk images need macOS")
    def test_writable_program_in_disk_image(self):
        folder = self.home/"volume/Kuvo.app/Contents/MacOS"
        folder.mkdir(parents=True)
        (folder/"kuvo").touch()
        (folder/"kuvo").chmod(0o775)
        image = self.home/"KuvoCode.dmg"
        subprocess.run(["hdiutil", "create", "-quiet", "-fs", "HFS+", "-srcfolder",
                        self.home/"volume", image], env=self.env, check=True)
        self.check(image, "MacOS/kuvo")
