#!/usr/bin/env python3
"""Runs a command that makes or opens a disk image, and ends it where macOS's disk image tool never answers.

    python3 -I scripts/disk-image-in-time.py <seconds> <image> <command> [arguments…]

hdiutil has no time limit of its own, and one that hangs would stop a release for hours without a word.
Past <seconds>, the command and everything it started is ended, by process and never by name, and
<image> (and dmgbuild's working copy beside it) is let go of. Then it's tried once more. If that one
hangs too, this says so and ends with 124. A command that ends by itself, well or not, is never run
again: its own exit status is this one's.
"""
import os
from pathlib import Path
import plistlib
import signal
import subprocess
import sys
import tempfile


def started_by(pid):
    """The process and all that came from it."""
    listed = subprocess.run(["/bin/ps", "-axo", "pid=,ppid="], capture_output=True, text=True).stdout
    children = {}
    for line in listed.splitlines():
        child, parent = map(int, line.split())
        children.setdefault(parent, []).append(child)
    found = [pid]
    for each in found:
        found += children.get(each, [])
    return found


def end(process):
    for how in (signal.SIGTERM, signal.SIGKILL):
        # (What a process that's gone left behind has another parent: so all of them are named first.)
        for pid in started_by(process.pid):
            try:
                os.kill(pid, how)
            except ProcessLookupError:
                pass
        try:
            process.wait(5)
            return
        except subprocess.TimeoutExpired:
            pass


def let_go(image):
    """Detaches the image, where the command that hung had attached it."""
    tool = ["/usr/bin/hdiutil"]
    try:
        info = subprocess.run([*tool, "info", "-plist"], capture_output=True, timeout=30).stdout
        for one in plistlib.loads(info)["images"]:
            path = Path(one["image-path"])
            if path.parent == image.parent and path.name.endswith(image.name):
                device = one["system-entities"][0]["dev-entry"]
                subprocess.run([*tool, "detach", "-force", device], capture_output=True, timeout=60)
    except (subprocess.TimeoutExpired, plistlib.InvalidFileException, LookupError) as error:
        print(f"Couldn't look for a disk image left open: {error}", file=sys.stderr, flush=True)


def main(seconds, image, *command):
    image = Path(image)
    image = image.parent.resolve() / image.name
    for last in (False, True):
        # (Said through a file: a process that can't be ended would keep a pipe, and its reader, open.)
        with tempfile.TemporaryFile() as said:
            process = subprocess.Popen(command, stdout=said, stderr=subprocess.STDOUT)
            try:
                status = process.wait(float(seconds))
            except subprocess.TimeoutExpired:
                status = None
                end(process)
            said.seek(0)
            print(said.read().decode(errors="replace"), end="", flush=True)
        if status is not None:
            return status if status >= 0 else 128 - status
        let_go(image)
        if not last:
            print(f"macOS's disk image tool didn't finish {image.name} in {seconds} seconds. Trying once more.", flush=True)
    print(f"macOS's disk image tool didn't finish {image.name} in {seconds} seconds, twice. "
          "Run the same command again: what's done is kept. If it hangs again, restart this Mac first.", file=sys.stderr)
    return 124


if __name__ == "__main__":
    if len(sys.argv) < 4:
        sys.exit(__doc__)
    sys.exit(main(*sys.argv[1:]))
