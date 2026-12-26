"""The owner's command that makes the Marketplace key, run in a terminal of its own with a pasteboard
of its own: this Mac's real clipboard is never touched, and what it makes is thrown away."""
import base64
import os
from pathlib import Path
import platform
import pty
import re
import select
import signal
import subprocess
import tempfile
import time
import unittest
import uuid

ROOT = Path(__file__).resolve().parent.parent


@unittest.skipUnless(platform.system() == "Darwin", "the clipboard it uses is a Mac's")
class MakeKey(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="kuvo-marketplace-key.")
        self.addCleanup(scratch.cleanup)
        self.home = Path(scratch.name)
        self.board = f"kuvo-test-{uuid.uuid4()}"
        text = (ROOT / "scripts/make-marketplace-key.sh").read_text()
        self.assertEqual(text.count("$.NSPasteboard.generalPasteboard"), 1)
        self.script = self.home / "script/make-marketplace-key.sh"
        self.script.parent.mkdir()
        self.script.write_text(text.replace("$.NSPasteboard.generalPasteboard", f'$.NSPasteboard.pasteboardWithName("{self.board}")'))
        self.addCleanup(self.ask, "board.releaseGlobally; ''")

    def ask(self, what):
        return subprocess.run(["osascript", "-l", "JavaScript", "-e", "ObjC.import('AppKit');", "-e",
                               f'const board = $.NSPasteboard.pasteboardWithName("{self.board}"); {what}'],
                              capture_output=True, text=True, check=True).stdout.strip()

    def held(self):
        return self.ask("const t = board.stringForType($.NSPasteboardTypeString); t.isNil() ? '' : t.js")

    def begin(self):
        """Runs it until it waits; what it has said so far."""
        (self.home / "tmp").mkdir(exist_ok=True)
        pid, terminal = pty.fork()
        if pid == 0:
            os.execve("/bin/bash", ["/bin/bash", str(self.script)],
                      {"HOME": str(self.home), "TMPDIR": str(self.home / "tmp"), "PATH": os.environ["PATH"], "TERM": "dumb"})
        self.addCleanup(os.close, terminal)
        said = self.until(terminal, "goes on the clipboard")
        self.assertIn("KUVO_MARKETPLACE_KEY", said, "the item's name is there to copy")
        self.assertEqual(self.held(), "", "and copying it takes no key's place")
        os.write(terminal, b"\n")
        after = self.until(terminal, "Then press Return here")
        self.assertNotIn("KUVO_MARKETPLACE_KEY", after)
        return pid, terminal, said + after

    def until(self, terminal, words=None):
        said, end = "", time.monotonic() + 30
        while time.monotonic() < end and (words is None or words not in said):
            if not select.select([terminal], [], [], 1)[0]:
                continue
            try:
                more = os.read(terminal, 65536)
            except OSError:
                break
            if not more:
                break
            said += more.decode()
        return said

    def left_nothing(self, private, said):
        self.assertEqual(self.held(), "", "the clipboard is cleared")
        self.assertNotIn(private, said)
        for path in self.home.rglob("*"):
            if path.is_file():
                self.assertNotIn(private.encode(), path.read_bytes(), path)

    def test_the_private_half_is_only_on_the_clipboard_and_only_until_return(self):
        pid, terminal, said = self.begin()
        private = self.held()
        self.assertEqual(len(base64.b64decode(private)), 48, "a whole PKCS #8 Ed25519 key, on one line")
        self.assertIn("org.nspasteboard.ConcealedType", self.ask("board.types.js.map(t => t.js).join(' ')"))
        shown = subprocess.run(["ps", "-axww", "-o", "command="], capture_output=True, text=True).stdout
        self.assertNotIn(private, shown)
        os.write(terminal, b"\n")
        said += self.until(terminal)
        self.assertEqual(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]), 0, said)
        self.left_nothing(private, said)
        public = re.search(r"(?m)^([A-Za-z0-9+/]{43}=)\r?$", said)[1]
        self.assertTrue(said.strip().endswith("node scripts/marketplace-list.mjs check-key"), "it isn't pinned for good before that passed")
        derived = subprocess.run(["node", "-e", """
const key = require("crypto").createPrivateKey({ key: Buffer.from(process.env.KEY, "base64"), format: "der", type: "pkcs8" });
process.stdout.write(Buffer.from(require("crypto").createPublicKey(key).export({ format: "jwk" }).x, "base64url").toString("base64"));"""],
                                 env={**os.environ, "KEY": private}, capture_output=True, text=True, check=True).stdout
        self.assertEqual(public, derived)

    def test_stopping_it_clears_the_clipboard_and_prints_no_key(self):
        pid, terminal, said = self.begin()
        private = self.held()
        self.assertTrue(private)
        os.write(terminal, b"\x03")
        said += self.until(terminal)
        self.assertNotEqual(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]), 0)
        self.left_nothing(private, said)
        self.assertIsNone(re.search(r"[A-Za-z0-9+/]{43}=", said))

    def test_anything_copied_after_the_key_ends_it_without_a_public_half(self):
        pid, terminal, said = self.begin()
        private = self.held()
        self.ask("board.clearContents; board.setStringForType('KUVO_MARKETPLACE_KEY', $.NSPasteboardTypeString); ''")
        os.write(terminal, b"\n")
        said += self.until(terminal)
        self.assertNotEqual(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]), 0)
        self.assertIn("Something else was copied", said)
        self.assertEqual(self.held(), "KUVO_MARKETPLACE_KEY", "what the person copied stays theirs")
        self.assertNotIn(private, said)
        self.assertIsNone(re.search(r"[A-Za-z0-9+/]{43}=", said))


if __name__ == "__main__":
    unittest.main()
