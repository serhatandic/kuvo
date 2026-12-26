"""Only a release's own build is Kuvo to macOS. macOS keeps what you allowed Kuvo Helper by its ID and
its signature, one entry for the whole Mac: a build someone makes to try, with the released ID and
another signature, took that entry, and the released Kuvo Helper then went missing from the lists in
System Settings (docs/architecture/mac-permissions.md)."""
import os
import plistlib
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).parent
REAL = "run.kuvo.code"


def executable(path, script):
    path.write_text(script)
    path.chmod(0o755)


@unittest.skipUnless(sys.platform == "darwin", "codesign is macOS's")
class Ids(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.out = self.root / "out"

    def run_script(self, name, *args, **given):
        # (None of the caller's own: a release's build or a test's would answer otherwise.)
        kept = {k: v for k, v in os.environ.items() if k in ("HOME", "TMPDIR", "PATH")}
        return subprocess.run([SCRIPTS / name, *args], env={**kept, **given}, capture_output=True, text=True)

    def helper(self, **given):
        built = {f"{name}_EXECUTABLE": "/usr/bin/true" for name in ("HELPER", "KEYS", "IN_APP")}
        return self.run_script("build-helper.sh", str(self.out), **{**built, **given})

    def ids(self):
        bundles = [self.out / "Kuvo Helper.app", self.out / "in-app/Kuvo Helper.app"]
        named = [plistlib.loads((bundle / "Contents/Info.plist").read_bytes())["CFBundleIdentifier"] for bundle in bundles]
        for program in [*bundles, self.out / "kuvo-keys"]:
            said = subprocess.run(["codesign", "-d", "--verbose=2", program], capture_output=True, text=True).stderr
            named.append(next(line.split("=", 1)[1] for line in said.splitlines() if line.startswith("Identifier=")))
        return named

    def test_a_build_to_try_has_ids_of_its_own(self):
        built = self.helper()
        self.assertEqual(built.returncode, 0, built.stderr)
        dev = f"{REAL}.dev"
        self.assertEqual(self.ids(), [f"{dev}.box"] * 4 + [dev])

    def test_the_released_id_is_only_a_releases(self):
        refused = self.helper(APP_ID=REAL)
        self.assertEqual(refused.returncode, 2)
        self.assertIn("Only a release", refused.stderr)
        self.assertFalse((self.out / "Kuvo Helper.app").exists())
        app = self.run_script("build-desktop-app.sh", APP_ID=REAL, OUT=str(self.out))
        self.assertEqual(app.returncode, 2)
        self.assertIn("Only a release", app.stderr)
        # One with no ID given is a copy of its own, and gets on to the next check.
        self.assertIn("Provide RUST_PROGRAMS", self.run_script("build-desktop-app.sh", OUT=str(self.out)).stderr)
        # A release's build, signed ad hoc until its signing step.
        built = self.helper(APP_ID=REAL, RELEASE="1")
        self.assertEqual(built.returncode, 0, built.stderr)
        self.assertEqual(self.ids(), [f"{REAL}.box"] * 4 + [REAL])

    def test_the_released_id_is_never_signed_with_another_certificate(self):
        # A signing identity, as codesign takes one: what it signs is ad hoc here, so it isn't Kuvo's.
        tools = self.root / "tools"
        tools.mkdir()
        (self.root / "bin").mkdir()
        for name in ("KuvoHelper", "KuvoHelperInApp", "kuvo-keys"):
            (self.root / "bin" / name).write_bytes(Path("/usr/bin/true").read_bytes())
            (self.root / "bin" / name).chmod(0o755)
        executable(tools / "swift", f'#!/bin/sh\ncase "$*" in *--show-bin-path*) echo "{self.root}/bin" ;; esac\n')
        executable(tools / "xcrun", "#!/bin/sh\necho 'minos 13.0'\n")
        executable(tools / "strip", "#!/bin/sh\n")
        executable(tools / "codesign", '#!/bin/bash\nargs=()\nfor arg; do case "$arg" in --timestamp*) ;; "Apple Development: Sam") args+=(-) ;; *) args+=("$arg") ;; esac; done\nexec /usr/bin/codesign "${args[@]}"\n')
        signed = {"PATH": f"{tools}:{os.environ['PATH']}", "SIGN_IDENTITY": "Apple Development: Sam", "KUVO_SIGNED_KEYS": "1", "PRIVATE_FEED": "1"}
        refused = self.run_script("build-helper.sh", str(self.out), APP_ID=REAL, **signed)
        self.assertEqual(refused.returncode, 1, refused.stderr)
        self.assertIn("isn't the Kuvo Helper that Macs already run", refused.stderr)
        self.assertFalse((self.out / "Kuvo Helper.app").exists())
        # A copy of its own takes any.
        built = self.run_script("build-helper.sh", str(self.out), APP_ID=f"{REAL}.privatefeedtest", **signed)
        self.assertEqual(built.returncode, 0, built.stderr)


if __name__ == "__main__":
    unittest.main()
