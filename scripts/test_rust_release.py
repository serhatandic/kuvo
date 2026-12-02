"""Release tool preparation through the actual shell command, with only curl stood in.
The real archives are checked separately by fetch-tools in an empty BUILD_HOME."""
import os
import platform
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().with_name("rust-release.sh")


@unittest.skipUnless(platform.system() == "Darwin" and platform.machine() == "arm64",
                     "release compilers are for Apple silicon")
class FetchTools(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="kuvo-release-tools.")
        self.addCleanup(scratch.cleanup)
        self.home = Path(scratch.name)
        self.tools = self.home / ".kuvo-code-build/tools"
        self.bin = self.home / "bin"
        self.bin.mkdir()
        self.executable(self.bin / "curl", """
printf called > "$HOME/downloaded"
while [ "$1" != "-o" ]; do shift; done
printf 'corrupt download' > "$2"
""")

    def executable(self, path, body):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("#!/bin/sh\n" + body + "\n")
        path.chmod(0o700)

    def fetch(self):
        return subprocess.run(["sh", str(SCRIPT), "fetch-tools"], capture_output=True, text=True,
                              env={"HOME": str(self.home), "TMPDIR": str(self.home),
                                   "PATH": f"{self.bin}:/usr/bin:/bin"})

    def test_existing_pinned_tools_are_kept_without_downloading(self):
        self.executable(self.tools / "ziglang/zig", "echo 0.17.1")
        self.executable(self.tools / "llvm-mingw-20261117-ucrt-macos-universal/bin/x86_64-w64-mingw32-clang", "exit 0")
        result = self.fetch()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.home / "downloaded").exists())
        self.assertFalse((self.home / ".kuvo-code").exists())

    def test_a_bad_download_is_not_installed_and_leaves_no_staging(self):
        result = self.fetch()
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue((self.home / "downloaded").exists())
        self.assertIn("FAILED", result.stdout + result.stderr)
        self.assertEqual(list(self.tools.iterdir()), [])
        self.assertFalse((self.home / ".kuvo-code").exists())

    def test_an_older_default_zig_does_not_pass_the_pin(self):
        zig = self.tools / "ziglang/zig"
        self.executable(zig, "echo 0.16.0")
        result = self.fetch()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("is not 0.17.1", result.stderr)
        self.assertFalse((self.home / "downloaded").exists())
        self.assertIn("0.16.0", zig.read_text())


if __name__ == "__main__":
    unittest.main()
