"""The owner's command that makes the Marketplace key, run in a terminal of its own with a pasteboard
of its own: this Mac's real clipboard is never touched, and what it makes is thrown away."""
import http.server
import os
from pathlib import Path
import platform
import pty
import re
import select
import shutil
import subprocess
import tempfile
import threading
import time
import unittest
import uuid

import marketplace_fixture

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

    def terminal(self, command, **env):
        """Runs it in a terminal of its own, in a folder of its own."""
        (self.home / "tmp").mkdir(exist_ok=True)
        pid, terminal = pty.fork()
        if pid == 0:
            os.execve(command[0], command, {"HOME": str(self.home), "TMPDIR": str(self.home / "tmp"), "PATH": os.environ["PATH"], "TERM": "dumb", **env})
        self.addCleanup(os.close, terminal)
        return pid, terminal

    def begin(self, command=None, returns=b"\n", **env):
        """Runs it until the key is on the clipboard and it waits again; what it has said so far."""
        pid, terminal = self.terminal(command or ["/bin/bash", str(self.script)], **env)
        said = self.until(terminal, "goes on the clipboard")
        self.assertIn("KUVO_MARKETPLACE_KEY\r\n", said, "the item's name is there to copy")
        self.assertIn("don't run this again", said, "said before there's a key")
        self.assertEqual(self.held(), "", "and copying it takes no key's place")
        os.write(terminal, returns)
        after = self.until(terminal, "Then press Return here")
        self.assertNotIn("KUVO_MARKETPLACE_KEY", after)
        return pid, terminal, said + after

    def ended(self, pid):
        return os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])

    def until(self, terminal, words=None, seconds=30):
        said, end = "", time.monotonic() + seconds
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

    def finishes(self, *args, **env):
        """The whole of it: both halves."""
        pid, terminal, said = self.begin(*args, **env)
        private = self.held()
        self.assertIn("org.nspasteboard.ConcealedType", self.ask("board.types.js.map(t => t.js).join(' ')"))
        shown = subprocess.run(["ps", "-axww", "-o", "command="], capture_output=True, text=True).stdout
        self.assertNotIn(private, shown)
        os.write(terminal, b"\n")
        said += self.until(terminal)
        self.assertEqual(self.ended(pid), 0, said)
        self.left_nothing(private, said)
        public = re.search(r"(?m)^([A-Za-z0-9+/]{43}=)\r?$", said)[1]
        self.assertTrue(said.strip().endswith("node scripts/marketplace-list.mjs check-key"), "it isn't pinned for good before that passed")
        self.assertIn("don't run this again and don't delete the item", said.split(public)[1])
        return private, public

    def tools(self, *more):
        """A PATH with only what macOS has, and `more`."""
        folder = self.home / f"bin-{uuid.uuid4()}"
        folder.mkdir()
        for tool in more:
            (folder / Path(tool).name).symlink_to(tool)
        return {"PATH": f"{folder}:/usr/bin:/bin", "HOMEBREW_PREFIX": str(self.home / "none")}

    def test_the_private_half_is_only_on_the_clipboard_and_the_same_bytes_whatever_makes_it(self):
        openssl = next((path for path in (f"{folder}/openssl" for folder in os.environ["PATH"].split(":") + ["/opt/homebrew/bin", "/usr/local/bin"])
                        if os.access(path, os.X_OK) and "OpenSSL" in subprocess.run([path, "version"], capture_output=True, text=True).stdout.split()), None)
        self.assertIsNotNone(openssl, "an OpenSSL is needed for its way of making the key")
        for maker in (shutil.which("node"), openssl):
            with self.subTest(maker=maker):
                private, public = self.finishes(**self.tools(maker))
                # Read and written again by Node.js, as the signing script reads it: byte for byte the same.
                again = subprocess.run(["node", "-e", """
const crypto = require("crypto"), key = crypto.createPrivateKey({ key: Buffer.from(process.env.KEY, "base64"), format: "der", type: "pkcs8" });
console.log(key.asymmetricKeyType, key.export({ format: "der", type: "pkcs8" }).toString("base64"), Buffer.from(crypto.createPublicKey(key).export({ format: "jwk" }).x, "base64url").toString("base64"));"""],
                                       env={**os.environ, "KEY": private}, capture_output=True, text=True, check=True).stdout.split()
                self.assertEqual(again, ["ed25519", private, public])

    def test_without_anything_that_can_make_the_key_it_says_so_first(self):
        # (macOS's own openssl is on that PATH, and doesn't know Ed25519.)
        pid, terminal = self.terminal(["/bin/bash", str(self.script)], **self.tools())
        said = self.until(terminal)
        self.assertNotEqual(self.ended(pid), 0)
        self.assertIn("Install Node.js", said)
        self.assertIn("Nothing was made", said)
        self.assertNotIn("In Kuvo", said)

    def test_it_runs_from_an_address_without_a_checkout(self):
        class Quiet(http.server.SimpleHTTPRequestHandler):
            def log_message(self, *_): pass
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), lambda *args: Quiet(*args, directory=str(self.script.parent)))
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        line = f"bash <(curl -fsSL http://127.0.0.1:{server.server_address[1]}/make-marketplace-key.sh)"
        for shell in ("/bin/zsh", "/bin/bash"):
            with self.subTest(shell=shell):
                self.finishes([shell, "-c", line])
        # Cut short on the way, it does nothing at all.
        whole = self.script.read_text()
        self.script.write_text(whole[:whole.index("    makes_keys \"$maker\"")])
        pid, terminal = self.terminal(["/bin/zsh", "-c", line])
        self.assertNotIn("In Kuvo", self.until(terminal))
        self.assertNotEqual(self.ended(pid), 0)

    def test_a_return_pressed_twice_or_held_answers_only_the_first_question(self):
        for returns in (b"\n\n", b"\n" * 40):
            pid, terminal, said = self.begin(returns=returns)
            private = self.held()
            self.assertTrue(private)
            said += self.until(terminal, "public half", seconds=2)
            self.assertNotIn("The public half", said)
            self.assertEqual(self.held(), private, "it still waits, with the key to paste")
            os.write(terminal, b"\n")
            said += self.until(terminal)
            self.assertEqual(self.ended(pid), 0, said)
            self.left_nothing(private, said)

    def test_with_a_real_key_pinned_it_makes_no_other(self):
        repo = self.home / "repo"
        (repo / "scripts").mkdir(parents=True)
        script = shutil.copy(self.script, repo / "scripts")
        marketplace_fixture.pin(repo, "A" * 43 + "=")
        pid, terminal = self.terminal(["/bin/bash", script])
        said = self.until(terminal)
        self.assertNotEqual(self.ended(pid), 0)
        self.assertIn("made and pinned already", said)
        self.assertNotIn("In Kuvo", said)
        marketplace_fixture.pin(repo, marketplace_fixture.PLACEHOLDER)
        self.finishes(["/bin/bash", script])

    def test_stopping_it_clears_the_clipboard_and_prints_no_key(self):
        pid, terminal, said = self.begin()
        private = self.held()
        self.assertTrue(private)
        os.write(terminal, b"\x03")
        said += self.until(terminal)
        self.assertNotEqual(self.ended(pid), 0)
        self.left_nothing(private, said)
        self.assertIn("If you saved the item, delete it in the Vault. Then run this again.", said)
        self.assertIsNone(re.search(r"[A-Za-z0-9+/]{43}=", said))
        # Before there's a key: nothing to put right.
        pid, terminal = self.terminal(["/bin/bash", str(self.script)])
        self.until(terminal, "goes on the clipboard")
        os.write(terminal, b"\x03")
        said = self.until(terminal)
        self.assertNotEqual(self.ended(pid), 0)
        self.assertIn("Stopped. Nothing was made.", said)

    def test_anything_copied_after_the_key_ends_it_without_a_public_half(self):
        pid, terminal, said = self.begin()
        private = self.held()
        self.ask("board.clearContents; board.setStringForType('KUVO_MARKETPLACE_KEY', $.NSPasteboardTypeString); ''")
        os.write(terminal, b"\n")
        said += self.until(terminal)
        self.assertNotEqual(self.ended(pid), 0)
        self.assertIn("Something else was copied", said)
        self.assertEqual(self.held(), "KUVO_MARKETPLACE_KEY", "what the person copied stays theirs")
        self.assertNotIn(private, said)
        self.assertIsNone(re.search(r"[A-Za-z0-9+/]{43}=", said))


if __name__ == "__main__":
    unittest.main()
