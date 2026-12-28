#!/usr/bin/env python3
"""Writes a release's commit and version into its finished Rust programs, before anything is signed.

    python3 -I scripts/stamp-programs.py <commit> <version> <program>...

A program has room for both (box/crates/kuvo_keeper/src/build_stamp.rs). Compiled in, a new commit
of the same source had most of the box and every final link built again. Each program must have the
room once, and empty: one that doesn't, or was stamped before, is refused, and none is changed.
A Mac program with a signature gets a new ad-hoc one (no key), as its linker gave it: the system
doesn't run it otherwise. The release's Developer ID replaces that later.
"""
from pathlib import Path
import re
import subprocess
import sys

MARK = b"kuvo-release-stamp-v1:::"
COMMIT, VERSION = 12, 36


def stamped(program, commit, version):
    data = Path(program).read_bytes()
    if data.count(MARK) != 1:
        sys.exit(f"stamp-programs: {program} has {data.count(MARK)} places for a stamp, not one.")
    at = data.index(MARK) + len(MARK)
    if data[at:at + COMMIT + VERSION] != b"-" * (COMMIT + VERSION):
        sys.exit(f"stamp-programs: {program} has a stamp already.")
    stamp = commit[:COMMIT].encode() + version.encode().ljust(VERSION, b"-")
    return data[:at] + stamp + data[at + len(stamp):]


def main(commit, version, *programs):
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        sys.exit("stamp-programs: a commit is its 40 hex digits.")
    if not re.fullmatch(r"\d+\.\d+\.\d+(-beta\.\d+)?", version) or len(version) > VERSION:
        sys.exit(f"stamp-programs: not a release's version: {version}")
    # Every one is read and checked before the first is written.
    for program, data in [(program, stamped(program, commit, version)) for program in programs]:
        Path(program).write_bytes(data)
        if data[:4] == b"\xcf\xfa\xed\xfe" and subprocess.run(
                ["/usr/bin/codesign", "--display", program], capture_output=True).returncode == 0:
            subprocess.run(["/usr/bin/codesign", "--force", "--sign", "-", program], check=True, capture_output=True)


if __name__ == "__main__":
    if len(sys.argv) < 4:
        sys.exit(__doc__)
    main(*sys.argv[1:])
