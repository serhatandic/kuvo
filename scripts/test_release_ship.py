"""Run on Apple silicon. Only the compilers, PC, Apple services and GitHub are stand-ins."""
import functools
import http.server
import json
import os
import platform
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import unittest

import marketplace_fixture

ROOT = Path(__file__).resolve().parents[1]
VERSION = "0.8.0-beta.101"


def executable(path, script):
    path.write_text("#!/bin/bash\nset -eu\n" + script + "\n")
    path.chmod(0o700)


@unittest.skipUnless(platform.system() == "Darwin" and platform.machine() == "arm64",
                     "the release tools need Apple silicon")
class Ship(unittest.TestCase):
    def setUp(self):
        (Path.home()/".kuvo-code-build").mkdir(exist_ok=True)
        tmp = tempfile.TemporaryDirectory(prefix="ship-", dir=Path.home()/".kuvo-code-build")
        self.addCleanup(tmp.cleanup)
        self.home = home = Path(tmp.name)
        self.repo = repo = home/"source"
        self.env = dict(HOME=str(home), BUILD_HOME=str(home), PATH=f"{home}/bin:{os.environ['PATH']}",
                        KUVO_WIN_HOST="kuvo@test.invalid", GH=str(home/"gh"), BRIDGE=str(home/"bridge"))
        shutil.copytree(ROOT/"scripts", repo/"scripts")
        (self.repo/"CHANGELOG.md").write_text("# Changelog\n\n## Unreleased\n\n## 0.8.0\n\nNothing you’d notice.\n")
        (repo/"box").mkdir()
        shutil.copy(ROOT/"box/rust-toolchain.toml", repo/"box")
        # A made-up Marketplace key: the real one's pinned only once its owner has made it.
        marketplace_fixture.pin_marketplace_key(repo, home)
        executable(repo/"scripts/sparkle.sh", 'echo "$HOME"')
        (home/"bin").mkdir()
        executable(home/"bin/sign_update", 'echo sensitive-output; exit 4')

    def call(self, *args, stdin="", **env):
        return subprocess.run(args, cwd=self.repo, env={**self.env, **env}, input=stdin, text=True,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT)

    def test_a_marketplace_key_nobody_is_known_to_have_stops_every_step_of_a_release(self):
        def stops(why):
            for step in ("build", "sign", "publish", "ship"):
                result = self.call("scripts/release.sh", step, VERSION)
                self.assertNotEqual(result.returncode, 0, step)
                self.assertIn(why, result.stdout, step)
            self.assertFalse((self.home/"releases").exists(), "nothing was begun")
        marketplace_fixture.sign(self.home)
        stops("isn't signed with the Marketplace key")
        marketplace_fixture.signed_list(self.home).unlink()
        stops("no list signed with the pinned key")
        marketplace_fixture.pin(self.repo, marketplace_fixture.PLACEHOLDER)
        stops("still the test key")
        marketplace_fixture.pin_marketplace_key(self.repo, self.home)
        self.assertNotIn("Marketplace", self.call("scripts/release.sh", "publish", VERSION).stdout)

    def test_appcast_failure(self):
        for key in ["", "bad"]:
            result = self.call("scripts/appcast.sh", VERSION, "scripts/release.sh", "unused",
                               SPARKLE_PRIVATE_KEY=key)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("sign_update", result.stdout)
            self.assertNotIn("sensitive-output", result.stdout)

    def ok(self, *args, **env):
        result = self.call(*args, **env)
        self.assertEqual(result.returncode, 0, result.stdout)
        return result.stdout

    def setup_tools(self, address):
        home, repo = self.home, self.repo
        self.ok("scripts/release.sh", "test-keys", str(home/"keys"), address)
        self.env["TEST_SPARKLE"] = subprocess.check_output([ROOT/"scripts/sparkle.sh"], text=True).strip()
        shutil.copy(repo/"scripts/release-test/gh.py", home/"gh")
        (home/"gh").chmod(0o700)
        executable(home/"bin/ssh", '[[ ${FAIL:-} != pc ]]')
        executable(home/"bin/security", """
if [[ "$1" == find-identity ]]; then
    if [[ ${FAIL:-} != identity ]]; then echo '  1) AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA "Developer ID Application: Test"'; fi
else
    [[ ${FAIL:-} != release ]] || exit 1
    base64 < "$HOME/keys/release.pem"
fi""")
        # (The Helper's own check signs a probe and verifies it, as for the real certificate.)
        executable(home/"bin/codesign", """
case "$*" in
    *--dryrun*) [[ ${FAIL:-} != private ]] ;;
    *--verify*-R=*'subject.OU] = C8Y523R7T5'*) [[ ${FAIL:-} != requirement ]] ;;
    *--identifier\\ run.kuvo.code.box*) [[ ${FAIL:-} != private ]] ;;
    *) exit 1 ;;
esac""")
        executable(home/"bin/xcrun", """
echo "$@" >> "$HOME/notary"
if [[ $2 == submit ]]; then
    echo '{"status":"Accepted","id":"fixture"}'
else
    [[ $2 == history && ${FAIL:-} != notary ]]
fi
""")
        executable(home/"bin/sign_update", """
[[ ${FAIL:-} != sparkle ]] || exit 1
exec "$TEST_SPARKLE/bin/sign_update" --ed-key-file - "$@" < "$HOME/keys/sparkle.seed"
""")
        keys = json.loads((home/"keys/keys.json").read_text())
        manifest = repo/"box/crates/kuvo_keeper/src/manifest.rs"
        manifest.parent.mkdir(parents=True, exist_ok=True)
        manifest.write_text(f'pub const RELEASE_UPDATE_KEY: &str = "{keys["release"]}";\npub const UPDATE_KEYS: &[&str] = &[RELEASE_UPDATE_KEY];\n')
        (repo/"scripts/build-desktop-app.sh").write_text(f'REAL_UPDATE_PUBLIC_KEY="{keys["sparkle"]}"\n')
        # Both old Mac clients read this shared feed, including when they allow betas.
        gh = str(home/"gh")
        self.ok(gh, "release", "create", "v0.7.2", "--draft", "--target", "main")
        self.ok(gh, "release", "edit", "v0.7.2", "--draft=false", "--latest")
        dmg, feed = home/"KuvoCode.dmg", home/"appcast.xml"
        dmg.write_text("0.7.2")
        self.ok(gh, "release", "upload", "v0.7.2", str(dmg))
        for version in ["0.7.2", "0.8.0-beta.1"]:
            dmg.write_text(version)
            xml = self.ok("scripts/appcast.sh", version, str(dmg), f"{address}/download/v{version}/KuvoCode.dmg")
            (home/version).write_text(xml)
        feed.write_text(self.ok("python3", "scripts/merge-appcast.py", str(home/"0.8.0-beta.1"), str(home/"0.7.2")))
        self.ok(gh, "release", "upload", "v0.7.2", str(feed))

    def test_preflight(self):
        self.setup_tools("http://127.0.0.1:9999")
        ship = ["scripts/release.sh", "ship", VERSION]
        for missing, message in [("identity", "Developer ID"), ("private", "private key"),
                                 ("requirement", "Keychain items of the Macs"), ("notary", "notarization"), ("release", "release key"),
                                 ("sparkle", "Sparkle"), ("auth", "gh auth"), ("rights", "Contents"),
                                 ("scopes", "Contents"), ("latest-access", "Latest"),
                                 ("immutable", "Latest"), ("pc", "build PC")]:
            result = self.call(*ship, FAIL=missing)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(message, result.stdout, result.stdout)
            self.assertIn("Stopped at preflight", result.stdout)
            self.assertFalse((self.home/"releases"/VERSION/"meta.json").exists())
        self.assertIn("--keychain-profile kuvo-notary", (self.home/"notary").read_text())
        key = self.home/"test.p8"
        config = dict(KUVO_NOTARY_KEY=str(key), KUVO_NOTARY_KEY_ID="KEYID", KUVO_NOTARY_ISSUER="TEAM")
        self.assertIn("KUVO_NOTARY_KEY", self.call(*ship, **config).stdout)
        key.write_text("fixture")
        result = self.call(*ship, **config, FAIL="pc")
        self.assertIn("build PC", result.stdout)
        self.ok("bash", "-c", 'source scripts/release.sh status 0.8.0; notarize test.zip', **config)
        calls = (self.home/"notary").read_text()
        for operation in ["history", "submit test.zip"]:
            self.assertIn(f"notarytool {operation} --key {key} --key-id KEYID --issuer TEAM", calls)
        self.assertIn("outside the checkout", self.call(*ship, **{**config, "KUVO_NOTARY_KEY": str(self.repo/"scripts/release.sh")}).stdout)
        self.assertIn("SIGN_IDENTITY", self.call(*ship, SIGN_IDENTITY="B"*40).stdout)
        self.ok("scripts/release.sh", "test-keys", str(self.home/"other"), "http://127.0.0.1:9999")
        shutil.copy(self.home/"other/sparkle.seed", self.home/"keys")
        self.assertIn("SUPublicEDKey", self.call(*ship).stdout)
        shutil.copy(self.home/"other/release.pem", self.home/"keys")
        self.assertIn("release key", self.call(*ship).stdout)

    def fixture(self, address):
        home, repo = self.home, self.repo
        self.setup_tools(address)
        for name in ["codesign", "xcrun"]:
            (home/"bin"/name).unlink()
        executable(repo/"scripts/sparkle.sh", 'echo "$TEST_SPARKLE"')
        for name in ["build-desktop-app.sh", "rust-release.sh", "build-desktop-pc.sh", "build-dmg.sh"]:
            script = repo/"scripts"/name
            shutil.copy(repo/"scripts/release-test/build.sh", script)
            script.chmod(0o700)
        executable(repo/"scripts/desktop-pc/check-install.sh", 'test -s "$1/install.sh" && test -s "$1/install.ps1"')
        with (repo/"scripts/build-desktop-app.sh").open("a") as app:
            for line in (ROOT/"scripts/build-desktop-app.sh").read_text().splitlines():
                if line.startswith("REAL_"):
                    print(line, file=app)
        executable(repo/"scripts/heavy.sh", 'shift; exec "$@"')
        for name in ["box/resources", "gpui/scripts/linux", "gpui/scripts/windows"]:
            (repo/name).parent.mkdir(parents=True, exist_ok=True)
            (repo/name).symlink_to(ROOT/name)
        (repo/"mac/helper").mkdir(parents=True)
        shutil.copy(ROOT/"mac/helper/KuvoHelper.entitlements", repo/"mac/helper")
        (home/"bridge").mkdir()
        self.ok("node", "-e", r"""
const fs = require("fs"), crypto = require("crypto"), base = process.env.BRIDGE;
const key = crypto.createPrivateKey(fs.readFileSync(base+"/../keys/release.pem"));
const pack = Buffer.from("bridge");
fs.writeFileSync(base+"/box-0.8.0-beta.1.tar.gz", pack);
const bytes = Buffer.from(JSON.stringify({version:"0.8.0-beta.1",kuvo:"box/1",spreads:true,
    engine:require("./box/resources/shared/engine-pin.json").version,
    pack:{size:pack.length, sha256:crypto.createHash("sha256").update(pack).digest("hex")}}));
fs.writeFileSync(base+"/boxes.json",JSON.stringify({manifest:bytes.toString("base64"),
    key:crypto.createPublicKey(key).export({format:"jwk"}).x,
    signature:crypto.sign(null,Buffer.concat([Buffer.from("kuvo-box v1\n"),bytes]),key).toString("base64")}));
""")
        # Interrupt each step in the scratch checkout, after the previous step's real work.
        driver = repo/"scripts/release.sh"
        driver.write_text(driver.read_text().replace('    PHASE=$1', '''    PHASE=$1
    if [[ $PHASE == "${FAIL:-}" && $PHASE != release-target && $PHASE != publish-plan && $PHASE != publish ]]; then exit 17; fi'''))
        self.ok("git", "init", "-q")
        self.ok("git", "add", ".")
        self.ok("git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                "commit", "-qm", "Release fixture")

    def test_resume_after_wsl_check_fix(self):
        self.ok("git", "init", "-q")
        self.ok("git", "add", "scripts")
        commit = ["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qam"]
        self.ok(*commit, "Build input")
        built = self.ok("git", "rev-parse", "HEAD").strip()
        (self.home/"bridge").mkdir()
        (self.home/"bridge/boxes.json").write_text("{}")
        resume = ["bash", "-c", f'source scripts/release.sh status {VERSION}; start; echo "$COMMIT"']
        self.assertEqual(self.ok(*resume).splitlines()[-1], built)
        with (self.repo/"scripts/desktop-pc/check-wsl.sh").open("a") as check:
            check.write("\n# Revised installation check\n")
        self.ok(*commit, "Fix WSL check")
        self.assertEqual(self.ok(*resume).splitlines()[-1], built)
        with (self.repo/"scripts/build-desktop-pc.sh").open("a") as build:
            build.write("\n# Different build inputs\n")
        self.ok(*commit, "Change PC build")
        self.assertNotEqual(self.call(*resume).returncode, 0)

    def test_stable(self):
        home = self.home
        self.serve()
        ship = ["scripts/release.sh", "ship", "0.8.0", "--test", str(home/"keys"), "--trial", str(home)]
        self.assertEqual(self.ok(*ship, stdin="0.8.0\n").count("Type the version"), 1)
        self.assertTrue((home/"keys/release-gateway.json").exists())
        self.assertEqual((home/"site/download/v0.7.2/appcast.xml").read_bytes(), (home/"appcast.xml").read_bytes())
        self.assertFalse((home/"test-releases/0.8.0/done/latest-appcast").exists())
        beta = self.call(*ship[:2], VERSION, *ship[3:])
        self.assertIn("Stopped at preflight", beta.stdout)
        self.assertIn("Latest", beta.stdout)
        address = (home/"keys/address").read_text().strip()
        self.ok("scripts/release.sh", "test-keys", str(home/"other"), address)
        for changed in [str(home/"other"), str(home/"keys")]:
            if changed.endswith("/keys"):
                (home/"keys/address").write_text("http://127.0.0.1:1")
            self.assertNotEqual(self.call(*ship[:4], changed, *ship[5:]).returncode, 0)
        for feed in ["boxes.json", "appcast.xml"]:
            self.assertEqual((home/"site/latest/download"/feed).read_bytes(),
                             (home/"site/download/beta"/feed).read_bytes())

    def serve(self):
        class Server(http.server.SimpleHTTPRequestHandler):
            def log_message(self, *args):
                pass

        home = self.home
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0),
                 functools.partial(Server, directory=str(home/"site")))
        self.addCleanup(server.server_close)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.shutdown)
        address = "http://127.0.0.1:" + str(server.server_port)
        self.fixture(address)

    def test_ship(self):
        self.serve()
        home = self.home
        ship = ["scripts/release.sh", "ship", VERSION, "--test", str(home/"keys"), "--trial", str(home)]
        stage = home/"test-releases"/VERSION
        self.assertNotEqual(self.call(*ship[:-2]).returncode, 0)
        if shutil.which("gh"):
            (home/"installed").mkdir()
            (home/"installed/gh").symlink_to(shutil.which("gh"))
            self.assertIn("installed gh", self.call(*ship[:-1], str(home/"installed"), FAIL="pc").stdout)
        # Older publishers could finish without updating Latest. A retry must still
        # check permission for that stage, even if everything else was complete.
        done = stage/"done"
        done.mkdir(parents=True)
        for marker in ["upload", "publish"]:
            (done/marker).write_text("earlier publisher")
            result = self.call(*ship, FAIL="immutable")
            self.assertIn("Stopped at preflight", result.stdout, result.stdout)
            self.assertIn("Latest", result.stdout)
        for marker in ["upload", "publish"]:
            (done/marker).unlink()
        times = {}
        latest = home/"site/latest/download/appcast.xml"
        previous = (home/"releases.json").read_bytes()
        for step in ["rust", "mac", "packs", "sign-box", "carried", "pc-windows-x64", "pc-windows-arm64",
                     "pc-linux-x64", "pc-linux-arm64", "install-sh", "pc-checked", "sign-apps", "assemble", "release-check",
                     "release-target", "publish-plan", "publish", "upload", "latest-appcast", "interrupted", "check"]:
            result = self.call(*ship, FAIL=step, stdin="incorrect\n" if step == "publish" else VERSION+"\n")
            if step == "publish":
                self.assertEqual((home/"releases.json").read_bytes(), previous)
            self.assertNotEqual(result.returncode, 0, result.stdout)
            phase = {"upload": "publish", "interrupted": "latest-appcast"}.get(step, step)
            self.assertIn("Stopped at "+phase, result.stdout, result.stdout)
            if step == "latest-appcast":
                self.assertEqual(latest.read_bytes(), (home/"appcast.xml").read_bytes())
            if step == "interrupted":
                self.assertFalse(latest.exists())
                self.assertTrue(latest.with_suffix(".xml.next").is_file())
                self.assertFalse((stage/"done/upload").exists())
            if step in ("upload", "check"):
                self.assertEqual(result.stdout.count("Type the version"), 1)
            self.assertFalse((stage/"done"/step).exists())
            self.assertFalse((stage/"done/publish").exists())
            for marker in (stage/"done").iterdir():
                self.assertEqual(times.setdefault(marker, marker.stat().st_mtime_ns), marker.stat().st_mtime_ns)
        self.assertNotIn("Type the version", self.ok(*ship))
        self.assertTrue((stage/"done/publish").exists())
        self.assertTrue(json.loads((home/"releases.json").read_text())["v"+VERSION]["prerelease"])
        self.assertTrue((stage/"done/latest-appcast").exists())
        self.assertEqual(latest.resolve(), home/"site/download/v0.7.2/appcast.xml")
        self.assertEqual(latest.with_name("KuvoCode.dmg").read_text(), "0.7.2")
        self.assertFalse(latest.with_suffix(".xml.next").exists())
        items = latest.read_text().split("<item>")[1:]
        self.assertEqual([item.split("</item>")[0] for item in items], [
            file.read_text().split("<item>")[1].split("</item>")[0]
            for file in [stage/"release/appcast.xml", home/"0.7.2"]])
        self.assertNotIn("Type the version", self.ok(*ship))
        self.ok("scripts/test_release_mac.sh", str(stage))
