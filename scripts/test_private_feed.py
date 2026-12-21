"""scripts/private-feed.sh prune: the feed keeps its newest builds, and never deletes a pack a build
it keeps still names. A Rust release names the TypeScript bridge's pack, an earlier version's
(box-0.8.0-beta.49.tar.gz in beta.52): when beta.49's own build fell off the feed, its pack went
with it, and every computer taking beta.52 found its bridge gone.

Each test has a feed folder of its own (PRIVATE_FEED_TEST), and builds put in it as `build` leaves
them: the disk image, every pack the build's boxes.json names, and that manifest kept beside the
feed (root/builds/<version>.json). A test feed keeps one build unless PRIVATE_FEED_KEEP says."""
import base64
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

FEED = str(Path(__file__).with_name("private-feed.sh"))
NODE = os.environ.get("NODE") or shutil.which("node") or sys.exit("test_private_feed.py needs Node: on the PATH, or NODE.")
BASE = "http://127.0.0.1:8791"
TARGETS = ["aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-unknown-linux-musl",
           "aarch64-unknown-linux-musl", "x86_64-pc-windows-gnullvm", "aarch64-pc-windows-gnullvm"]


def envelope(manifest):
    # (prune only reads the names; the signature is never checked there.)
    return {"manifest": base64.b64encode(json.dumps(manifest).encode()).decode(), "signature": "", "key": ""}


def pack(name):
    return {"url": f"{BASE}/{name}", "sha256": "0" * 64}


class Feed:
    def __init__(self, test):
        self.folder = Path(tempfile.mkdtemp(prefix="kuvo-private-feed-prune."))
        test.addCleanup(subprocess.run, ["rm", "-rf", str(self.folder)], check=True)
        self.feed = self.folder / "root/feed"
        self.feed.mkdir(parents=True)
        self.builds = self.folder / "root/builds"

    def put(self, name, text="pack"):
        (self.feed / name).write_text(text)

    def build(self, version, manifest, recorded=True, live=False, appcast=False):
        """A build as `build` leaves it: its image, its packs, boxes.json naming them, and the appcast
        offering it (after 0.8.0, `live`: the -current ones, beside 0.8.0's frozen ones)."""
        self.put(f"Kuvo-{version}.dmg", "image")
        if live or appcast:
            self.put("appcast-current.xml" if live else "appcast.xml", f'<rss><channel><item><enclosure url="{BASE}/Kuvo-{version}.dmg" type="application/octet-stream"/></item></channel></rss>')
        names = [manifest["pack"]["url"]] + [p["url"] for p in manifest.get("packs", {}).values()]
        if "bridge" in manifest:
            bridge = json.loads(base64.b64decode(json.loads(manifest["bridge"])["manifest"]))
            names.append(bridge["pack"]["url"])
        for url in names:
            self.put(url.rsplit("/", 1)[1])
        text = json.dumps(envelope(manifest))
        (self.feed / ("boxes-current.json" if live else "boxes.json")).write_text(text)
        if recorded:
            self.builds.mkdir(exist_ok=True)
            (self.builds / f"{version}.json").write_text(text)

    def prune(self, keep=1):
        environment = {k: v for k, v in os.environ.items() if not k.startswith("PRIVATE_FEED")}
        environment.update(PRIVATE_FEED_TEST=str(self.folder), PRIVATE_FEED_KEEP=str(keep), NODE=NODE)
        return subprocess.run([FEED, "prune"], env=environment, capture_output=True, text=True, check=True).stdout

    def files(self):
        return sorted(path.name for path in self.feed.iterdir())


def typescript(version):
    return {"version": version, "pack": pack(f"box-{version}.tar.gz")}


def rust(version, bridge):
    return {
        "version": version, "launch": "rust", "pack": pack(f"box-{version}.tar.gz"),
        "packs": {target: pack(f"box-{version}-{target}.tar.gz") for target in TARGETS},
        "bridge": json.dumps(envelope(typescript(bridge))),
    }


def rust_files(version, bridge):
    return [f"Kuvo-{version}.dmg", f"box-{bridge}.tar.gz", f"box-{version}.tar.gz"] + \
        [f"box-{version}-{target}.tar.gz" for target in TARGETS]


@unittest.skipUnless(sys.platform == "darwin", "codesign is macOS's")
class HelperSigning(unittest.TestCase):
    """A build whose Kuvo Helper isn't the one Macs run, to their Keychain, never gets built. With real
    signatures, made ad hoc: such a program's requirement is its own hash alone."""
    RELEASED = str(Path(__file__).with_name("helper-requirement.sh"))

    def check(self, *args, **more):
        return subprocess.run([self.RELEASED, *args], env={**os.environ, **more}, capture_output=True, text=True)

    def build(self, **more):
        feed = Feed(self)
        (feed.folder / "root/feed-url").write_text(f"{BASE}/appcast.xml\n")
        environment = {k: v for k, v in os.environ.items() if not k.startswith("PRIVATE_FEED")}
        environment.update(PRIVATE_FEED_TEST=str(feed.folder), NODE=NODE, **more)
        result = subprocess.run([FEED, "build", "0.8.0-beta.901"], env=environment, capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(feed.files(), [], "nothing is published")
        return result.stderr

    def test_a_helper_with_another_signature_is_refused(self):
        refused = self.check("--identity", "-")
        self.assertEqual(refused.returncode, 1)
        self.assertIn("couldn't read their Keychain items", refused.stderr)
        self.assertIn("Developer ID", refused.stderr)
        # The same program passes the requirement it does meet.
        self.assertEqual(self.check("--identity", "-", HELPER_REQUIREMENT='identifier "run.kuvo.code.box"').returncode, 0)
        with tempfile.TemporaryDirectory() as folder:
            helper = Path(folder) / "Kuvo Helper"
            shutil.copy("/usr/bin/true", helper)
            self.assertEqual(self.check(str(helper)).returncode, 1, "a program Apple signed isn't Kuvo's")
            self.assertEqual(self.check(str(helper) + " missing").returncode, 1)

    def test_a_private_build_stops_before_anything_is_built(self):
        self.assertIn("Nothing was built", self.build(HELPER_REQUIREMENT='identifier "run.kuvo.code.box" and anchor apple generic'))
        # One that fits gets on to the next check.
        self.assertIn("needs staged Rust programs", self.build(HELPER_REQUIREMENT='identifier "run.kuvo.code.box"'))


class Prune(unittest.TestCase):
    def test_a_bridge_named_by_a_kept_build_stays_when_its_own_build_goes(self):
        feed = Feed(self)
        feed.build("0.8.0-beta.49", typescript("0.8.0-beta.49"))
        feed.build("0.8.0-beta.52", rust("0.8.0-beta.52", "0.8.0-beta.49"))
        said = feed.prune()
        self.assertIn("Removed 0.8.0-beta.49", said)
        self.assertEqual(feed.files(), sorted(["boxes.json"] + rust_files("0.8.0-beta.52", "0.8.0-beta.49")))
        # (The build gone, its manifest goes with it.)
        self.assertEqual(sorted(p.name for p in feed.builds.iterdir()), ["0.8.0-beta.52.json"])

    def test_a_pack_no_kept_build_names_goes(self):
        feed = Feed(self)
        feed.build("0.8.0-beta.49", typescript("0.8.0-beta.49"))
        feed.build("0.8.0-beta.52", rust("0.8.0-beta.52", "0.8.0-beta.49"))
        feed.build("0.8.0-beta.53", rust("0.8.0-beta.53", "0.8.0-beta.50"))
        feed.prune()
        self.assertEqual(feed.files(), sorted(["boxes.json"] + rust_files("0.8.0-beta.53", "0.8.0-beta.50")))

    def test_the_newest_build_is_known_by_the_feeds_own_manifest(self):
        feed = Feed(self)
        feed.build("0.8.0-beta.52", rust("0.8.0-beta.52", "0.8.0-beta.49"), recorded=False)
        feed.build("0.8.0-beta.53", rust("0.8.0-beta.53", "0.8.0-beta.49"), recorded=False)
        feed.prune()
        self.assertEqual(feed.files(), sorted(["boxes.json"] + rust_files("0.8.0-beta.53", "0.8.0-beta.49")))

    def test_a_kept_build_whose_manifest_is_unknown_keeps_every_pack(self):
        # The user's feed when this came: beta.51 to beta.53 put there before builds were recorded.
        feed = Feed(self)
        for version in ["0.8.0-beta.51", "0.8.0-beta.52", "0.8.0-beta.53"]:
            feed.build(version, rust(version, "0.8.0-beta.49"), recorded=False)
        before = feed.files()
        said = feed.prune(keep=2)
        self.assertEqual(feed.files(), [name for name in before if name != "Kuvo-0.8.0-beta.51.dmg"])
        self.assertIn("kept every pack", said)

    def test_the_last_build_before_0_8_0_stays_while_its_frozen_feed_offers_it(self):
        # Builds after 0.8.0 go in the live feeds; appcast.xml and boxes.json stay the last build's
        # before it, which every earlier copy still reads: its image and packs stay.
        feed = Feed(self)
        feed.build("0.8.0-beta.60", rust("0.8.0-beta.60", "0.8.0-beta.49"), appcast=True)
        feed.build("0.8.1-beta.1", rust("0.8.1-beta.1", "0.8.0-beta.49"), live=True)
        feed.build("0.8.1-beta.2", rust("0.8.1-beta.2", "0.8.0-beta.49"), live=True)
        said = feed.prune()
        self.assertIn("Removed 0.8.1-beta.1", said)
        self.assertNotIn("Removed 0.8.0-beta.60", said)
        self.assertEqual(feed.files(), sorted(
            ["appcast.xml", "appcast-current.xml", "boxes.json", "boxes-current.json"]
            + rust_files("0.8.0-beta.60", "0.8.0-beta.49")
            + [name for name in rust_files("0.8.1-beta.2", "0.8.0-beta.49") if name != "box-0.8.0-beta.49.tar.gz"]))


if __name__ == "__main__":
    unittest.main()
