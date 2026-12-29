"""Stamp a linked release program for real, then the private feed's pre-signing stamp guard.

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


def stamp(commit, version="9.0.0-beta.1"):
    return f"kuvo-release-stamp-v1:::{commit[:12]}{version:-<36} "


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

            release = {"KUVO_RELEASE_BUILD": "1"}
            self.assertEqual(compiles(placeholder, {}).returncode, 0, "a developer's build")
            refused = compiles(placeholder, release)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("still the test key", refused.stderr)
            self.assertEqual(compiles(PIN, release).returncode, 0)

    def test_a_stamp_written_after_linking_is_what_the_program_reads(self):
        with tempfile.TemporaryDirectory(prefix="kuvo-linked-stamp.") as scratch:
            home = Path(scratch)
            env = {"HOME": scratch, "TMPDIR": scratch, "PATH": os.environ["PATH"]}
            rustc = shutil.which("rustc") or os.environ.get("RUSTC")
            self.assertIsNotNone(rustc, "Rust compiler needed for the release stamp test")
            if os.uname().sysname == "Darwin":
                # rust-objcopy needs the toolchain's libLLVM to strip the executable.
                sysroot = subprocess.check_output([rustc, "--print", "sysroot"], env=env, text=True).strip()
                env["DYLD_LIBRARY_PATH"] = str(Path(sysroot) / "lib")
            stamp = ROOT / "box/crates/kuvo_keeper/src/build_stamp.rs"
            source = home / "main.rs"
            source.write_text(f'#[path = "{stamp}"] mod build_stamp;\n'
                              'fn main() { println!("{:?} {:?}", build_stamp::commit(), build_stamp::version()); }\n')
            binary = home / "program"
            def stamped(commit, version, *programs):
                return subprocess.run(["python3", "-I", ROOT / "scripts/stamp-programs.py", commit, version, *programs],
                                      env=env, capture_output=True, text=True)
            commit = "be91d442af60" + "a" * 28
            for lto, units in [("fat", 1), ("thin", 4)]:
                subprocess.run([rustc, "--edition=2024", "-Copt-level=s", f"-Clto={lto}", f"-Ccodegen-units={units}",
                                "-Cstrip=symbols", source, "-o", binary], env=env, check=True)
                self.assertEqual(subprocess.check_output([binary], env=env, text=True), "None None\n")
                linked = binary.read_bytes()
                empty = home / "empty"
                empty.write_bytes(b"no room")
                refused = stamped(commit, "0.8.0-beta.106", binary, empty)
                self.assertIn("0 places for a stamp", refused.stderr)
                self.assertEqual(binary.read_bytes(), linked, "one was stamped though another was refused")
                self.assertEqual(stamped(commit, "0.8.0-beta.106", binary).returncode, 0)
                self.assertIn(commit[:12].encode(), binary.read_bytes())
                self.assertEqual(subprocess.check_output([binary], env=env, text=True),
                                 'Some("be91d442af60") Some("0.8.0-beta.106")\n')
                self.assertIn("has a stamp already", stamped(commit, "0.8.0-beta.107", binary).stderr)

    def test_the_mac_program_is_stamped_for_a_release_and_compiled_with_its_version_otherwise(self):
        with tempfile.TemporaryDirectory(prefix="kuvo-mac-program.") as scratch:
            home = Path(scratch).resolve()
            repo, target = home / "repo", home / "repo/gpui/target"
            (repo / "scripts").mkdir(parents=True)
            (repo / "gpui").mkdir()
            for name in ["build-mac-program.sh", "heavy.sh", "sccache-server.sh", "linked-programs.py", "stamp-programs.py"]:
                shutil.copy2(ROOT / "scripts" / name, repo / "scripts" / name)
            (repo / "gpui/main.rs").write_text("one")
            (repo / ".gitignore").write_text("target\n")
            cargo = home / "bin/cargo"
            cargo.parent.mkdir()
            cargo.write_text(f"""#!/bin/sh
[ "$1" != metadata ] || {{ echo '{{"target_directory":"{target}"}}'; exit; }}
[ ! -e "$HOME/fresh" ] || exit 0
mkdir -p "{target}/release"
echo "kuvo-release-stamp-v1:::{'-' * 48} compiled=$KUVO_APP_VERSION$GITHUB_SHA${{RUSTC_WRAPPER:+ in turn through $KUVO_RUSTC_NEXT}}" > "{target}/release/kuvo"
chmod 755 "{target}/release/kuvo"
echo "{target}/release/kuvo: {repo}/gpui/main.rs" > "{target}/release/kuvo.d"
""")
            cargo.chmod(0o755)
            env = {"HOME": scratch, "TMPDIR": scratch, "PATH": f"{cargo.parent}:{Path(shutil.which('node')).parent}:/usr/bin:/bin",
                   "KUVO_HEAVY_DIR": scratch, "KUVO_HEAVY_CANONICAL": "", "KUVO_HEAVY_MEMORY": "0"}
            git = ["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid"]

            def commit(text):
                (repo / "gpui/main.rs").write_text(text)
                subprocess.run([*git, "add", "."], cwd=repo, env=env, check=True)
                subprocess.run([*git, "commit", "-qm", text, "--allow-empty"], cwd=repo, env=env, check=True)
                return subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=repo, env=env, text=True).strip()

            def build(**more):
                return subprocess.run([repo / "scripts/build-mac-program.sh", home / "kuvo"], env={**env, **more}, capture_output=True, text=True)

            subprocess.run(["git", "init", "-q"], cwd=repo, env=env, check=True)
            of = commit("one")
            local = build(VERSION="1.2.3-try")
            self.assertEqual(local.returncode, 0, local.stderr)
            self.assertIn("compiled=1.2.3-try\n", (home / "kuvo").read_text())
            self.assertIn("v1:::------", (home / "kuvo").read_text())
            made = build(VERSION="9.0.0-beta.1", GITHUB_SHA=of)
            self.assertEqual(made.returncode, 0, made.stderr)
            self.assertIn(stamp(of) + "compiled=\n", (home / "kuvo").read_text())
            # Beside a build of the box: in the same turns, still through the cache.
            (home / ".cargo").mkdir()
            (home / ".cargo/config.toml").write_text('[build]\nrustc-wrapper = "/cache/other"\n')
            made = build(VERSION="9.0.0-beta.1", GITHUB_SHA=of, KUVO_BIG_TURNS=scratch)
            self.assertIn(stamp(of) + "compiled= in turn through /cache/other\n", (home / "kuvo").read_text(), made.stderr)
            # The next version of the same source: nothing compiled again, and its own stamp.
            (home / "fresh").touch()
            later = commit("one")
            again = build(VERSION="9.0.0-beta.2", GITHUB_SHA=later)
            self.assertIn("was built from this source already", again.stdout, again.stderr)
            self.assertIn(stamp(later, "9.0.0-beta.2"), (home / "kuvo").read_text())
            # Other source that Cargo took for the same: refused.
            stale = build(VERSION="9.0.0-beta.3", GITHUB_SHA=commit("two"))
            self.assertNotEqual(stale.returncode, 0)
            self.assertIn("isn't known to be of this source", stale.stderr)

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
                    (path / name).write_text(stamp(commit) + PIN)
            # (Checked in a copy with a made-up Marketplace key pinned: the real one's its owner's to make.)
            (home / "copy/scripts").mkdir(parents=True)
            marketplace_fixture.pin(home / "copy", PIN)
            for script in ["rust-release.sh", "marketplace-pin.sh", "stamp-programs.py"]:
                shutil.copy2(RELEASE.with_name(script), home / "copy/scripts" / script)
            check = [str(home / "copy/scripts/rust-release.sh"), "check-stamp", str(programs), commit]
            subprocess.run(check, env=env, check=True)
            linux = programs / "rust-program-x86_64-unknown-linux-musl/kuvo-box"
            def pieces(key):
                return "|".join(key[at:at + 8] for at in range(0, len(key), 8))
            linux.write_text(stamp(commit) + pieces(PIN))
            subprocess.run(check, env=env, check=True)
            for held, why in [(PIN + marketplace_fixture.PLACEHOLDER, "signed with the test key"), ("", "with the pinned key"),
                              (PIN + pieces(marketplace_fixture.PLACEHOLDER), "signed with the test key"),
                              (pieces(PIN)[:-5], "with the pinned key")]:
                linux.write_text(stamp(commit) + held)
                refused = subprocess.run(check, env=env, capture_output=True, text=True)
                self.assertNotEqual(refused.returncode, 0)
                self.assertIn(why, refused.stderr)
            linux.write_text(stamp(commit) + PIN)
            other = "f" * 40
            for held, why in [(commit + "9.0.0-beta.1", "has 0 stamps"), (stamp(commit) * 2, "has 2 stamps"),
                              (stamp("-" * 12, ""), "was never stamped"), (stamp(other), "is stamped ffffffffffff, not"),
                              (stamp(commit, ""), "is stamped with no version"),
                              (stamp(commit, "9.0.0-beta.2"), "is stamped 9.0.0-beta.2, not 9.0.0-beta.1")]:
                linux.write_text(held + PIN)
                refused = subprocess.run([*check, "9.0.0-beta.1"], env=env, capture_output=True, text=True)
                self.assertNotEqual(refused.returncode, 0, why)
                self.assertIn(why, refused.stderr)
                self.assertIn("x86_64-unknown-linux-musl: kuvo-box isn't stamped as built from", refused.stderr)
            linux.write_text(stamp(commit) + PIN)
            subprocess.run([*check, "9.0.0-beta.1"], env=env, check=True)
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
