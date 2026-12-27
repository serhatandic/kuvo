"""Run the release's real Rust build script, then the private feed's pre-signing stamp guard.

Only throwaway binaries, environment, home and feed are used: no keychain, build signing or release
publishing. The fixture is not a cross-platform release; rust-release.sh's existing check handles
that separately.
"""
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest

import marketplace_fixture

ROOT = Path(__file__).resolve().parent.parent
RELEASE = ROOT / "scripts/rust-release.sh"
FEED = ROOT / "scripts/private-feed.sh"
TARGETS = ["aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-unknown-linux-musl",
           "aarch64-unknown-linux-musl", "x86_64-pc-windows-gnullvm", "aarch64-pc-windows-gnullvm"]
PIN = "A" * 43 + "="


class Stamp(unittest.TestCase):
    def test_a_release_doesnt_compile_with_the_marketplace_test_key(self):
        with tempfile.TemporaryDirectory(prefix="kuvo-marketplace-key.") as scratch:
            home = Path(scratch)
            env = {"HOME": scratch, "TMPDIR": scratch, "PATH": os.environ["PATH"]}
            rustc = shutil.which("rustc") or os.environ.get("RUSTC")
            self.assertIsNotNone(rustc, "Rust compiler needed for the release key test")
            text = (ROOT / "box/crates/kuvo_keeper/src/marketplace_key.rs").read_text()
            placeholder = re.search(r'TEST_MARKETPLACE_KEY: &str = "(.*)"', text)[1]

            def compiles(pinned, version):
                source = home / "key.rs"
                source.write_text(re.sub(r'(?m)^(pub const MARKETPLACE_KEY: &str = )".*"', rf'\1"{pinned}"', text))
                return subprocess.run([rustc, "--edition=2024", "--crate-type=lib", source, "--out-dir", home],
                                      env={**env, **version}, capture_output=True, text=True)

            release = {"KUVO_APP_VERSION": "0.8.0"}
            self.assertEqual(compiles(placeholder, {}).returncode, 0, "a developer's build")
            refused = compiles(placeholder, release)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("still the test key", refused.stderr)
            self.assertEqual(compiles(PIN, release).returncode, 0)

    def test_commit_survives_release_linking_without_any_analytics_or_printing(self):
        with tempfile.TemporaryDirectory(prefix="kuvo-linked-stamp.") as scratch:
            home = Path(scratch)
            env = {"HOME": scratch, "TMPDIR": scratch, "PATH": os.environ["PATH"]}
            rustc = shutil.which("rustc") or os.environ.get("RUSTC")
            self.assertIsNotNone(rustc, "Rust compiler needed for the release stamp test")
            keeper = ROOT / "box/crates/kuvo_keeper"
            build = home / "build-script"
            subprocess.run([rustc, "--edition=2024", keeper / "build.rs", "-o", build], env=env, check=True)
            commit = "be91d442af60" + "a" * 28
            output = subprocess.check_output([build], env={**env, "GITHUB_SHA": commit}, text=True)
            self.assertIn(f"cargo:rustc-env=KUVO_BUILD_COMMIT={commit[:12]}\n", output)
            no_stamp = subprocess.check_output([build], env=env, text=True)
            self.assertNotIn("cargo:rustc-env=KUVO_BUILD_COMMIT=", no_stamp)

            # Link the real stamp module as the only work of a stripped release executable.
            if os.uname().sysname == "Darwin":
                # rust-objcopy needs the toolchain's libLLVM to strip the executable.
                sysroot = subprocess.check_output([rustc, "--print", "sysroot"], env=env, text=True).strip()
                env["DYLD_LIBRARY_PATH"] = str(Path(sysroot) / "lib")
            source = home / "main.rs"
            source.write_text(f'#[path = "{keeper}/src/build_stamp.rs"] mod build_stamp;\n'
                              'fn main() { build_stamp::retain(); }\n')
            binary = home / "program"
            subprocess.run([rustc, "--edition=2024", "-Copt-level=s", "-Clto=fat", "-Ccodegen-units=1",
                            "-Cstrip=symbols", source, "-o", binary],
                           env={**env, "KUVO_BUILD_COMMIT": commit[:12]}, check=True)
            self.assertTrue(commit[:12].encode() in binary.read_bytes(), "missing linked release stamp")

    def test_feed_refuses_a_missing_stamp_before_signing(self):
        with tempfile.TemporaryDirectory(prefix="kuvo-release-stamp.") as scratch:
            home = Path(scratch)
            env = {"HOME": scratch, "TMPDIR": scratch, "PATH": os.environ["PATH"]}
            commit = "0123456789abcdef" * 2 + "01234567"
            stage = home / "rust-release/9.0.0-beta.1"
            programs = stage / "programs"
            (stage / "bridge").mkdir(parents=True)
            (stage / "built-from").write_text(f"commit {commit}\n")
            for target in TARGETS:
                path = programs / f"rust-program-{target}"
                path.mkdir(parents=True)
                for program in ["kuvo-box", "kuvo-keeper"]:
                    name = program + (".exe" if "windows" in target else "")
                    (path / name).write_text(commit[:12] + PIN)
            # (Checked in a copy with a made-up Marketplace key pinned: the real one's its owner's to make.)
            (home / "copy/scripts").mkdir(parents=True)
            marketplace_fixture.pin(home / "copy", PIN)
            for script in ["rust-release.sh", "marketplace-pin.sh"]:
                shutil.copy2(RELEASE.with_name(script), home / "copy/scripts" / script)
            check = [str(home / "copy/scripts/rust-release.sh"), "check-stamp", str(programs), commit]
            subprocess.run(check, env=env, check=True)
            linux = programs / "rust-program-x86_64-unknown-linux-musl/kuvo-box"
            def pieces(key):
                return "|".join(key[at:at + 8] for at in range(0, len(key), 8))
            linux.write_text(commit[:12] + pieces(PIN))
            subprocess.run(check, env=env, check=True)
            for held, why in [(PIN + marketplace_fixture.PLACEHOLDER, "signed with the test key"), ("", "with the pinned key"),
                              (PIN + pieces(marketplace_fixture.PLACEHOLDER), "signed with the test key"),
                              (pieces(PIN)[:-5], "with the pinned key")]:
                linux.write_text(commit[:12] + held)
                refused = subprocess.run(check, env=env, capture_output=True, text=True)
                self.assertNotEqual(refused.returncode, 0)
                self.assertIn(why, refused.stderr)
            linux.write_text(commit[:12] + PIN)
            (programs / "rust-program-x86_64-unknown-linux-musl/kuvo-keeper").write_text("unstamped")
            (home / "root/feed").mkdir(parents=True)
            (home / "root/feed-url").write_text("http://127.0.0.1:8791/appcast.xml")
            refused = subprocess.run([str(FEED), "build", "9.0.0-beta.1"], env={
                **env, "PRIVATE_FEED_TEST": scratch
            }, capture_output=True, text=True)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("the Rust release has missing or incorrect commit stamps", refused.stderr)
            self.assertIn("x86_64-unknown-linux-musl", refused.stderr)
            self.assertEqual(list((home / "root/feed").iterdir()), [])
            self.assertFalse((home / "test.keychain-db").exists())


if __name__ == "__main__":
    unittest.main()
