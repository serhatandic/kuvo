#!/usr/bin/env python3
"""Checks that the programs Cargo left are of the source here, before a release takes them.

    python3 -I scripts/linked-programs.py begin <starts> <checkout>
    python3 -I scripts/linked-programs.py check <starts> <checkout> <program>...

Cargo goes by the times of files. A program it didn't link again could be of older source, and since
the commit is written in after the link, nothing in the program would say so. So each has a record
beside it (<program>.inputs): what was in every file it was built from, as Cargo lists them, and
what came out. A program linked since the build began gets a new one; one that's older has to match
the one it has. Settings and dependencies aren't in it: Cargo compares those by what they say.

A build that's stopped, or fails, leaves programs with no record. So <starts> holds when each start
of it was and the source it had, until a check has passed: a program linked since one of them is
known to be of that source, and is taken where the files it was built from are the same here.
<starts> is in Cargo's target folder, which holds the programs.
"""
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import time


def git(checkout, *arguments):
    return subprocess.check_output(["git", "-C", str(checkout), *arguments], text=True)


def tree_of(checkout):
    """Git's name for all that's here, or "" where something was changed and not committed."""
    if git(checkout, "status", "--porcelain", "--untracked-files=no"):
        return ""
    return git(checkout, "rev-parse", "HEAD^{tree}").strip()


def read(starts):
    # (None: another release of this checkout has just passed its check, and left a record of each.)
    return json.loads(starts.read_text()) if starts.exists() else []


def begin(starts, checkout):
    begun = read(starts)
    begun.append({"since": time.time(), "tree": tree_of(checkout)})
    # (A checkout that never built has no target folder yet.)
    starts.parent.mkdir(parents=True, exist_ok=True)
    starts.write_text(json.dumps(begun[-20:]) + "\n")


def linked_here(program, files, begun, tree, checkout):
    """Whether a start of this build linked it, from the files as they are here."""
    start = next((start for start in reversed(begun) if program.stat().st_mtime >= start["since"]), None)
    if start is None:
        return False
    # (The last start is this build's own.)
    if start is begun[-1] or tree and start["tree"] == tree:
        return True
    if not tree or not start["tree"]:
        return False
    names = {str(file.relative_to(checkout)) for file in files}
    # (What Git doesn't keep could have changed without a word.)
    kept = set(git(checkout, "ls-tree", "-r", "-z", "--name-only", tree).split("\0"))
    changed = set(git(checkout, "diff", "--name-only", "--no-renames", "-z", start["tree"], tree).split("\0"))
    return names <= kept and not names & changed


def inputs(program, target, checkout):
    listed = program.with_suffix(".d")
    line = next(line for line in listed.read_text().splitlines() if line.startswith(f"{program}:".replace(" ", "\\ ")))
    names = re.split(r"(?<!\\) ", line)[1:]
    files = set()
    for path in (Path(name.replace("\\ ", " ")).resolve() for name in names if name):
        # (What a build script wrote is in Cargo's folder, and made from files that are listed too.)
        if path.is_relative_to(checkout) and not path.is_relative_to(target):
            files.update(file for file in path.rglob("*") if file.is_file()) if path.is_dir() else files.add(path)
    if not files:
        sys.exit(f"linked-programs: {listed} names no source of this checkout.")
    return sorted(files)


def digest_of(files, checkout):
    digest = hashlib.sha256()
    for file in files:
        content = hashlib.sha256(file.read_bytes()).hexdigest() if file.exists() else "gone"
        digest.update(f"{file.relative_to(checkout)}\0{content}\n".encode())
    return digest.hexdigest()


def check(starts, checkout, programs):
    begun, tree = read(starts), tree_of(checkout)
    for program in programs:
        record = Path(f"{program}.inputs")
        files = inputs(program, starts.parent, checkout)
        now = {"inputs": digest_of(files, checkout), "program": hashlib.sha256(program.read_bytes()).hexdigest()}
        if linked_here(program, files, begun, tree, checkout):
            record.write_text(json.dumps(now) + "\n")
            print(f"{program.parts[-3]}: {program.name} linked.")
        elif record.exists() and json.loads(record.read_text()) == now:
            print(f"{program.parts[-3]}: {program.name} was built from this source already.")
        else:
            sys.exit(f"linked-programs: {program} wasn't linked again, and isn't known to be of this source. "
                     f"Delete {program.parent} and build again.")
    starts.unlink(missing_ok=True)


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "begin":
        begin(Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve())
    elif len(sys.argv) > 4 and sys.argv[1] == "check":
        check(Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve(), [Path(name).resolve() for name in sys.argv[4:]])
    else:
        sys.exit(__doc__)
