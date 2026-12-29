"""Run on Apple silicon: python3 -m unittest discover -s scripts -p test_release_ship.py. Only the compilers, PC, Apple services and GitHub are stand-ins."""
import base64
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
        # Waiting takes no time here: each wait is noted, and what a test has happen meanwhile happens.
        executable(home/"bin/sleep", 'echo "$1" >> "$HOME/waits"; [[ ! -x "$HOME/meanwhile" ]] || exec "$HOME/meanwhile" "$1" "$PPID"')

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
        self.assertEqual((home/"keys").stat().st_mode & 0o777, 0o700)
        for name in ("release.pem", "sparkle.seed", "boat-key"):
            self.assertEqual((home/"keys"/name).stat().st_mode & 0o777, 0o600)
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
        for name in ["build-mac-program.sh", "build-desktop-app.sh", "rust-release.sh", "build-desktop-pc.sh", "build-dmg.sh"]:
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
        for name in ["KuvoHelper.entitlements", "Info.plist"]:
            shutil.copy(ROOT/"mac/helper"/name, repo/"mac/helper")
        (home/"bridge").mkdir()
        pack = home/"bridge/box-0.8.0-beta.1.tar.gz"
        self.ok("tar", "-czf", pack, "-C", "box/resources/shared", "engine-pin.json")
        pack.chmod(0o644)
        self.ok("node", "-e", r"""
const fs = require("fs"), crypto = require("crypto"), base = process.env.BRIDGE;
const key = crypto.createPrivateKey(fs.readFileSync(base+"/../keys/release.pem"));
const pack = fs.readFileSync(base+"/box-0.8.0-beta.1.tar.gz");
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
    if [[ $PHASE == "${FAIL:-}" && $PHASE != release-target && $PHASE != publish-plan ]]; then exit 17; fi'''))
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
        # A stable release only where the command says so in words.
        unsaid = self.call(*ship)
        self.assertNotEqual(unsaid.returncode, 0)
        self.assertIn("0.8.0 is a stable release, which goes to everyone, and the command doesn't say so. Add --stable", unsaid.stdout)
        self.assertFalse((home/"test-releases/0.8.0").exists())
        ship.append("--stable")
        # (Every address is behind too, those of Latest among them.)
        addresses = ["latest/download/"+name for name in ["boxes.json", "appcast.xml", "boxes-current.json", "appcast-current.xml"]]
        self.behind({address: b"an older file" for address in addresses})
        self.catches_up_one_by_one()
        published = self.ok("bash", "-c", 'umask 077; exec "$@"', "ship", *ship)
        for folder in ("release", "out"):
            for path in (home/"test-releases/0.8.0"/folder).rglob("*"):
                self.assertIn(path.stat().st_mode & 0o7777, (0o644, 0o755), path)
        self.assertIn("GitHub's Latest becomes v0.8.0 instead of v0.7.2", published)
        for address in addresses:
            self.assertIn(f"/{address}: still an older file", published)
        self.assertFalse(json.loads((home/"releases.json").read_text())["v0.8.0"]["prerelease"])
        self.assertTrue((home/"keys/release-gateway.json").exists())
        self.assertEqual((home/"site/download/v0.7.2/appcast.xml").read_bytes(), (home/"appcast.xml").read_bytes())
        self.assertFalse((home/"test-releases/0.8.0/done/latest-appcast").exists())
        beta = self.call(*ship[:2], VERSION, *ship[3:-1])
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

    def behind(self, files):
        """What these public addresses still give, whatever is in place there (None: nothing yet)."""
        for address, old in files.items():
            file = self.home/"cache"/address
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_bytes(b"404" if old is None else old)

    def catches_up_one_by_one(self):
        # One address at each wait, once everything is published.
        executable(self.home/"meanwhile", """
ls "$HOME"/test-releases/*/done/upload > /dev/null 2>&1 || exit 0
find "$HOME/cache" -type f | sort | head -n 1 | while read -r one; do rm "$one"; done""")

    def serve(self):
        home = self.home

        class Server(http.server.SimpleHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                old = home/"cache"/self.path.lstrip("/")
                if not old.is_file():
                    return super().do_GET()
                body = old.read_bytes()
                self.send_response(404 if body == b"404" else 200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0),
                 functools.partial(Server, directory=str(home/"site")))
        self.addCleanup(server.server_close)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.shutdown)
        address = self.address = "http://127.0.0.1:" + str(server.server_port)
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
        for step in ["rust", "mac-program", "packs", "mac", "sign-box", "carried", "pc-windows-x64", "pc-windows-arm64",
                     "pc-linux-x64", "pc-linux-arm64", "install-sh", "pc-checked", "sign-apps", "assemble", "release-check",
                     "release-target", "publish-plan", "publish", "upload", "latest-appcast", "interrupted", "check"]:
            result = self.call(*ship, FAIL=step)
            if step == "publish":
                self.assertIn("A beta: a pre-release, on the beta channel. GitHub's Latest stays v0.7.2.", result.stdout)
                self.assertEqual((home/"releases.json").read_bytes(), previous)
            self.assertNotEqual(result.returncode, 0, result.stdout)
            phase = {"upload": "publish", "interrupted": "latest-appcast"}.get(step, step)
            self.assertIn("Stopped at "+phase, result.stdout, result.stdout)
            if step == "sign-box":
                app = stage/"mac/build/Kuvo.app"
                app.chmod(0o700)
                refused = self.call("scripts/release.sh", "sign", VERSION, "--test", home/"keys")
                self.assertNotEqual(refused.returncode, 0)
                self.assertIn("Kuvo.app is 0700", refused.stdout)
                self.assertFalse((stage/"signed/box-work").exists())
                app.chmod(0o755)
            if step == "latest-appcast":
                self.assertEqual(latest.read_bytes(), (home/"appcast.xml").read_bytes())
            if step == "interrupted":
                self.assertFalse(latest.exists())
                self.assertTrue(latest.with_suffix(".xml.next").is_file())
                self.assertFalse((stage/"done/upload").exists())
            if step == "mac":
                waits = self.ok("scripts/release.sh", "sign", VERSION, "--test", str(home/"keys"))
                self.assertIn("Nothing of", waits)
            self.assertFalse((stage/"done"/step).exists())
            self.assertFalse((stage/"done/publish").exists())
            for marker in (stage/"done").iterdir():
                self.assertEqual(times.setdefault(marker, marker.stat().st_mtime_ns), marker.stat().st_mtime_ns)
        self.ok(*ship)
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
        self.assertIn("Nothing to do", self.ok(*ship))
        self.ok("scripts/test_release_mac.sh", str(stage))

    def test_the_mac_program_compiles_beside_the_six(self):
        self.serve()
        home = self.home
        ship = ["scripts/release.sh", "ship", VERSION, "--test", str(home/"keys"), "--trial", str(home)]
        done = home/"test-releases"/VERSION/"done"
        # The six fail while it compiles: it ends with them.
        executable(home/"compiling", """
echo $$ > "$HOME/$1.pid"
until [[ -s "$HOME/build-mac-program.pid" && -s "$HOME/rust-release.pid" ]]; do /bin/sleep 0.05; done
[[ $1 != rust-release ]] || { echo "error: a crate of the box"; exit 9; }
exec /bin/sleep 60""")
        result = self.call(*ship)
        self.assertIn("error: a crate of the box", result.stdout, result.stdout)
        self.assertIn("Stopped at rust", result.stdout)
        self.assertNotIn("Mac app's program wasn't built", result.stdout)
        self.assertEqual(list(done.iterdir()), [])
        pid = int((home/"build-mac-program.pid").read_text())
        self.assertRaises(ProcessLookupError, os.kill, pid, 0)
        # It fails: said then, with its error, and again once the six are done, which stay.
        executable(home/"compiling", """
[[ $1 != build-mac-program ]] || { echo "error: a crate of the app"; exit 9; }
[[ $1 != rust-release ]] || { /bin/sleep 1; echo "the six are built"; }""")
        result = self.call(*ship)
        self.assertIn("Stopped at mac-program", result.stdout, result.stdout)
        first, _, last = result.stdout.partition("the six are built")
        self.assertIn("error: a crate of the app", first)
        self.assertIn("error: a crate of the app", last)
        self.assertEqual([mark.name for mark in done.iterdir()], ["rust"])
        (home/"compiling").unlink()
        # One with no version and commit written in goes no further.
        (home/"unstamped").touch()
        result = self.call(*ship)
        self.assertIn("kuvo was never stamped", result.stdout, result.stdout)
        self.assertIn("Stopped at mac-program", result.stdout)
        (home/"unstamped").unlink()
        self.assertIn("Stopped at packs", self.call(*ship, FAIL="packs").stdout)
        self.assertEqual(sorted(mark.name for mark in done.iterdir()), ["mac-program", "rust"])

    def staged(self):
        """The beta staged and ready to publish, on a channel that has an earlier one. The command that publishes it."""
        self.serve()
        home = self.home
        to = ["--test", str(home/"keys"), "--trial", str(home)]
        result = self.call("scripts/release.sh", "ship", VERSION, *to, FAIL="release-check")
        self.assertIn("Stopped at release-check", result.stdout, result.stdout)
        self.stage = home/"test-releases"/VERSION
        gh = str(home/"gh")
        self.ok(gh, "release", "create", "beta", "--prerelease", "--target", "main")
        older = home/"older"
        older.mkdir()
        self.channel = ["Kuvo.dmg", "KuvoCode.dmg", "KuvoSetup-x64.exe", "KuvoSetup-arm64.exe", "appcast.xml", "boxes.json", "install.ps1", "install.sh"]
        for name in self.channel:
            (older/name).write_text(f"the older {name}")
        manifest = base64.b64encode(json.dumps(dict(version="0.8.0-beta.100")).encode()).decode()
        (older/"boxes.json").write_text(json.dumps(dict(manifest=manifest)))
        shutil.copy(home/"0.8.0-beta.1", older/"appcast.xml")
        for name in self.channel:
            self.ok(gh, "release", "upload", "beta", str(older/name))
        (home/"changes").unlink()
        self.own = sorted([file.name for file in (self.stage/"release").iterdir()])
        return ["scripts/release.sh", "publish", VERSION, *to]

    def releases(self):
        return json.loads((self.home/"releases.json").read_text())

    def changes(self):
        file = self.home/"changes"
        return file.read_text().splitlines() if file.exists() else []

    def whole_publication(self):
        """Every change a publication makes, in order: nothing more, and none twice."""
        def put(tag, name):
            return [f"release upload {tag} {name}.next", f"release delete-asset {tag} {name}", f"api PATCH name={name}"]

        planned = subprocess.check_output(["node", "scripts/release-lanes.mjs", "entries", str(self.stage/"tmp/plan.json"), "own"],
                                          cwd=self.repo, text=True)
        tag = "v"+VERSION
        return [f"release create {tag} kuvo", *[f"release upload {tag} {line.split()[0]}" for line in planned.splitlines()],
                f"release edit {tag} kuvo", *[change for name in self.channel for change in put("beta", name)], *put("v0.7.2", "appcast.xml")]

    def made(self):
        # (Without the id a rename names, and what follows the file's name.)
        return [" ".join(["api", "PATCH", words[-1]] if words[0] == "api" else words[:4]) for words in map(str.split, self.changes())]

    def published(self):
        """It's all there: by the record, the files and what the plan said of the release."""
        site, releases = self.home/"site", self.releases()
        self.assertEqual(sorted(a["name"] for a in releases["v"+VERSION]["assets"]), self.own)
        self.assertEqual(sorted(a["name"] for a in releases["beta"]["assets"]), sorted(self.channel))
        for folder, tag in [("own", "v"+VERSION), ("channel", "beta"), ("latest", "v0.7.2")]:
            for file in (self.stage/"out"/folder).iterdir():
                self.assertEqual(file.read_bytes(), (site/"download"/tag/file.name).read_bytes(), file)
        self.assertTrue(releases["v"+VERSION]["prerelease"])
        self.assertFalse(releases["v"+VERSION]["draft"])
        self.assertEqual((site/"latest/download").resolve().name, "v0.7.2")

    def test_a_reason_stops_it_before_anything_is_public(self):
        publish, home = self.staged(), self.home
        before = self.releases()
        head = self.ok("git", "rev-parse", "HEAD").strip()
        other = "a"*40

        def stops(why, *more, changed=False, **env):
            result = self.call(*publish, *more, **env)
            self.assertNotEqual(result.returncode, 0, result.stdout)
            self.assertIn(why, result.stdout, result.stdout)
            self.assertNotIn("Type the version", result.stdout)
            if not changed:
                self.assertEqual(self.changes(), [], why)
                self.assertEqual(self.releases(), before, why)

        stops("is a beta, and the command says --stable. Nothing was done.", "--stable")
        setup = self.stage/"release/KuvoSetup-x64.exe"
        setup.chmod(0o700)
        stops("KuvoSetup-x64.exe is 0700")
        setup.chmod(0o755)
        # The commit of the files, of the checkout and of the tag.
        tags = home/"tags.json"
        tags.write_text(json.dumps({"v"+VERSION: other}))
        stops("already exists and doesn't point directly to "+head, "--target", head)
        tags.unlink()
        meta = (self.stage/"meta.json").read_text()
        (self.stage/"meta.json").write_text(meta.replace(VERSION, "0.8.0-beta.99"))
        stops("0.8.0-beta.99")
        (self.stage/"meta.json").write_text(meta)
        source = self.repo/"scripts/appcast.sh"
        text = source.read_text()
        source.write_text(text+"# changed\n")
        stops("This checkout has changes not committed")
        self.ok("git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qam", "Another build input")
        stops(f"is built from {head}, and this checkout is at ")
        self.ok("git", "reset", "-q", "--hard", head)
        (self.stage/"published").mkdir()
        (self.stage/"published/target").write_text(other)
        stops("started with a different target", "--target", head)
        (self.stage/"published/target").unlink()
        # The channel and Latest.
        stops("Couldn't read which release is GitHub's Latest", FAIL="latest-access")
        stops("GitHub's list of releases can't be read", FAIL="publish-plan")
        latest = home/"site/latest/download"
        old = os.readlink(latest)
        latest.unlink()
        latest.symlink_to(home/"site/download/beta")
        stops("Before 0.8.0, gh needs access to the editable appcast.xml on v0.7.2 as Latest")
        latest.unlink()
        latest.symlink_to(old)
        for change, why in [(dict(prerelease=False), "The beta tag's release isn't a pre-release"), (dict(draft=True), "the beta tag's release is a draft")]:
            (home/"releases.json").write_text(json.dumps({**before, "beta": {**before["beta"], **change}}))
            result = self.call(*publish)
            self.assertIn(why, result.stdout)
            self.assertEqual(self.changes(), [])
        (home/"releases.json").write_text(json.dumps(before))
        newer = home/"site/download/beta/boxes.json"
        text = newer.read_text()
        newer.write_text(json.dumps(dict(manifest=base64.b64encode(b'{"version":"0.8.0-beta.102"}').decode())))
        stops("boxes.json on beta has a newer release than "+VERSION)
        newer.write_text(text)
        # A dry run says the same plan, and does nothing.
        self.assertIn("GitHub's Latest stays v0.7.2.", self.ok(*publish, "--dry-run"))
        self.assertEqual(self.releases(), before)

        # Another file in GitHub's record than the one uploaded: still a draft, and the channel as it was.
        stops("install.sh on v"+VERSION+" isn't the file that was uploaded, by GitHub's own record", changed=True, FAIL="wrong:install.sh")
        self.assertTrue(self.releases()["v"+VERSION]["draft"])
        self.assertEqual(self.releases()["beta"], before["beta"])
        draft = (home/"releases.json").read_text()
        moved = json.loads(draft)
        moved["v"+VERSION]["target_commitish"] = other
        (home/"releases.json").write_text(json.dumps(moved))
        stops(f"The existing draft targets {other} instead of {head}", changed=True)
        self.assertEqual(self.releases(), moved)
        (home/"releases.json").write_text(draft)

    def test_what_went_public_is_what_the_plan_said_before_the_channel_changes(self):
        publish, home = self.staged(), self.home
        before = self.releases()["beta"]
        for failure, why in [("latest-moves", f"GitHub's Latest is v{VERSION}, and it should be v0.7.2"),
                             ("stable-after-all", "should be out as a beta, and GitHub has it as a stable release")]:
            kept = (home/"releases.json").read_bytes(), os.readlink(home/"site/latest/download")
            result = self.call(*publish, FAIL=failure)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(why, result.stdout, result.stdout)
            self.assertIn("The beta channel wasn't changed.", result.stdout)
            self.assertEqual(self.releases()["beta"], before)
            (home/"releases.json").write_bytes(kept[0])
            shutil.rmtree(home/"site/download"/("v"+VERSION))
            (home/"site/latest/download").unlink()
            (home/"site/latest/download").symlink_to(kept[1])
        # A file of the channel that isn't the one uploaded: the one there stays.
        result = self.call(*publish, FAIL="wrong:install.sh.next")
        self.assertIn("The install.sh there is as it was", result.stdout, result.stdout)
        self.assertIn("the older install.sh", (home/"site/download/beta/install.sh").read_text())
        # GitHub's record is a moment behind each change: it's read again, and nothing is done twice.
        (home/"changes").unlink()
        self.ok(*publish, FAIL="late")
        self.published()
        self.assertEqual(self.made(), ["release delete-asset beta install.sh.next", *self.whole_publication()[-6:]])

    def test_a_file_whose_sum_github_does_not_give_is_downloaded_to_check(self):
        publish = self.staged()
        self.ok(*publish, FAIL="unsummed")
        self.published()
        self.assertEqual(self.made(), self.whole_publication())

    def test_every_cut_off_goes_on_without_doing_anything_twice(self):
        publish, home = self.staged(), self.home
        # The whole time, people are given what was there before.
        site = home/"site"
        self.behind({f"download/v{VERSION}/{name}": None for name in self.own})
        self.behind({"download/beta/"+name: b"an older file" for name in self.channel})
        cuts = 0
        while not (self.stage/"done/upload").exists():
            # Cut just after a change, before this computer knows of it; the next time just before the one after.
            (self.home/"changes-of-run").unlink(missing_ok=True)
            made = len(self.changes())
            result = self.call(*publish, CUT="before:2" if cuts % 2 else "after:1", FAIL="check")
            # (The last run finds every change made.)
            self.assertEqual(len(self.changes()), made + (0 if (self.stage/"done/upload").exists() else 1), result.stdout)
            cuts += 1
        self.published()
        self.assertEqual(self.made(), self.whole_publication())
        self.assertEqual(cuts, len(self.whole_publication())+1)
        shutil.rmtree(home/"cache")
        self.ok(*publish)
        self.assertEqual(self.made(), self.whole_publication())
        self.assertTrue((self.stage/"done/publish").exists())

    def test_the_rental_image_never_changes_how_the_release_ended(self):
        """Its own failures are account/test/template.test.ts's. Here the release ends the same with each."""
        publish, home, repo = self.staged(), self.home, self.repo
        done, key = self.stage/"done/image", "boat_stand_in_key_0123456789"
        # Boat's part, which ends as told. It says what it was given, never the key.
        (repo/"account/boat-template").mkdir(parents=True)
        (repo/"account/boat-template/build.mjs").write_text("""
import fs from "node:fs";
const how = process.env.IMAGE, home = process.env.HOME;
if (process.env.BOAT_BUILD_KEY !== "%s") process.exit(3);
fs.appendFileSync(home + "/images", process.argv.slice(2).join(" ") + "\\n");
if (!fs.existsSync(home + "/test-releases/%s/done/publish")) process.exit(4);
if (how === "stopped") {
  process.on("SIGTERM", () => { console.error("it was stopped"); process.exit(1); });
  setInterval(() => {}, 1000);
  process.kill(process.ppid, "SIGTERM");
} else if (how === "hung") {
  process.on("SIGTERM", () => {});
  setInterval(() => {}, 1000);
} else if (how !== "good") { console.error("build.mjs: " + how); process.exit(1); }
""" % (key, VERSION))
        # A test release has its own key. The Keychain isn't opened for it.
        given = home/"keys/boat-key"
        self.assertRegex(given.read_text(), r"^boat_test_[0-9a-f]{32}\n$")
        given.write_text(key+"\n")
        security = (home/"bin/security").read_text()
        executable(home/"bin/security", 'if [[ "$*" == *"Kuvo rental image key"* ]]; then touch %s; exit 44; fi\n' % (home/"opened") + security)
        made = "The rental image is ready: new rentals start with Kuvo "+VERSION+"."
        kept = "No new rental image (above). Rentals start from the last good one."
        for how, last in [("the check failed", kept), ("boat couldn't be reached", kept), ("stopped", kept), ("hung", "It isn't certain which image new rentals start from (above)"), ("no key", "No new rental image: the test folder has no boat-key"), ("good", made)]:
            if how == "no key":
                given.unlink()
            elif how == "good":
                given.write_text(key+"\n")
            (self.stage/"done/publish").unlink(missing_ok=True)
            said = self.ok(*publish, BOAT_API_BASE="http://127.0.0.1:1", IMAGE=how, **({"KUVO_TEST_IMAGE_SECONDS": "3"} if how == "hung" else {}))
            self.assertTrue((self.stage/"done/publish").exists(), how)
            self.assertLess(said.index(f"Kuvo {VERSION} is published"), said.index("→ image"))
            self.assertTrue(said.strip().splitlines()[-1].startswith(last), said)
            self.assertNotIn(key, said)
            self.assertNotIn("Stopped at", said)
            self.assertEqual(done.exists(), how == "good")
            self.assertEqual(list(self.home.rglob("*.lock")), [], how)
        self.assertFalse((home/"opened").exists())
        self.published()
        self.assertEqual(self.made(), self.whole_publication())
        self.assertEqual(set((home/"images").read_text().splitlines()),
                         {f"--release {VERSION} --minutes 45 --feed {self.address}/download/v{VERSION}/boxes.json"})

    def test_a_cache_that_is_behind(self):
        publish, home = self.staged(), self.home
        addresses = {f"download/v{VERSION}/{name}": None for name in self.own}
        addresses.update({"download/beta/"+name: (home/"older"/name).read_bytes() for name in self.channel})
        addresses["latest/download/appcast.xml"] = (home/"appcast.xml").read_bytes()
        self.behind(addresses)
        # Closed while it looks: everything is published all the same.
        executable(home/"meanwhile", '[[ ! -e "$HOME/test-releases/%s/done/upload" ]] || kill -TERM "$2"' % VERSION)
        closed = self.call(*publish)
        self.assertEqual(closed.returncode, 130, closed.stdout)
        self.assertIn(f"All of {VERSION} is published; the same command only looks again", closed.stdout)
        for address, old in addresses.items():
            self.assertIn(f"/{address}: "+("not there yet (HTTP 404)" if old is None else "still an older file"), closed.stdout)
        self.published()
        self.assertEqual(self.made(), self.whole_publication())
        self.assertFalse((self.stage/"done/publish").exists())
        # Run again it only looks, until the last address is through. It waits for a connection too.
        self.catches_up_one_by_one()
        catches_up = (home/"meanwhile").read_text()
        (home/"offline").touch()
        executable(home/"meanwhile", '[[ "$1" != 60 ]] || rm -f "$HOME/offline"; [[ ! -f "$HOME/offline" ]] || exit 0')
        with (home/"meanwhile").open("a") as meanwhile:
            meanwhile.write(catches_up)
        (home/"waits").unlink()
        before = (home/"releases.json").read_bytes()
        looked = self.ok(*publish)
        self.assertNotIn("release-check", looked)
        self.assertIn("GitHub doesn't answer.", looked)
        self.assertEqual((home/"waits").read_text().split().count("60"), len(addresses))
        said = looked.split("GitHub doesn't give people these yet")[1:]
        self.assertEqual([part.count("/download/") for part in said][:3], [len(addresses)-1, len(addresses)-2, len(addresses)-3])
        self.assertIn(f"people get every file of {VERSION}", looked)
        self.assertEqual((home/"releases.json").read_bytes(), before)
        self.assertEqual(self.made(), self.whole_publication())
        self.assertTrue((self.stage/"done/publish").exists())
        self.assertIn("Nothing to do", self.ok(*publish))
        # A later release has the channel, or Latest: this one is no longer waited for.
        (self.stage/"done/publish").unlink()
        later = json.loads(before)
        next(a for a in later["beta"]["assets"] if a["name"] == "install.sh")["digest"] = "sha256:"+"0"*64
        (home/"releases.json").write_text(json.dumps(later))
        self.assertIn("beta has another install.sh now", self.call(*publish).stdout)
        (home/"releases.json").write_bytes(before)
        (home/"site/latest/download").unlink()
        (home/"site/latest/download").symlink_to(home/"site/download/beta")
        self.assertIn("GitHub's Latest is beta now, not v0.7.2", self.call(*publish).stdout)
