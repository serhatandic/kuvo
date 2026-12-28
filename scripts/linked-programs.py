#!/usr/bin/env python3
"""Checks that the programs Cargo left are of the source here, before a release takes them.

    python3 -I scripts/linked-programs.py <since> <checkout> <program>...

Cargo goes by the times of files. A program it didn't link again could be of older source, and since
the commit is written in after the link, nothing in the program would say so. So each has a record
beside it (<program>.inputs): what was in every file it was built from, as Cargo lists them, and
what came out. A program linked since <since> (seconds) gets a new one; one that's older has to
match the one it has. Settings and dependencies aren't in it: Cargo compares those by what they say.
"""
import hashlib
import json
from pathlib import Path
import re
import sys


def inputs(program, checkout):
    listed = program.with_suffix(".d")
    line = next(line for line in listed.read_text().splitlines() if line.startswith(f"{program}:".replace(" ", "\\ ")))
    names = re.split(r"(?<!\\) ", line)[1:]
    files = set()
    for path in (Path(name.replace("\\ ", " ")).resolve() for name in names if name):
        # (What a build script wrote is in Cargo's folder, and made from files that are listed too.)
        if path.is_relative_to(checkout) and not path.is_relative_to(program.parents[2]):
            files.update(file for file in path.rglob("*") if file.is_file()) if path.is_dir() else files.add(path)
    if not files:
        sys.exit(f"linked-programs: {listed} names no source of this checkout.")
    digest = hashlib.sha256()
    for file in sorted(files):
        content = hashlib.sha256(file.read_bytes()).hexdigest() if file.exists() else "gone"
        digest.update(f"{file.relative_to(checkout)}\0{content}\n".encode())
    return digest.hexdigest()


def main(since, checkout, *programs):
    checkout = Path(checkout).resolve()
    for program in (Path(name).resolve() for name in programs):
        record = Path(f"{program}.inputs")
        now = {"inputs": inputs(program, checkout), "program": hashlib.sha256(program.read_bytes()).hexdigest()}
        if program.stat().st_mtime >= int(since):
            record.write_text(json.dumps(now) + "\n")
            print(f"{program.parts[-3]}: {program.name} linked.")
        elif record.exists() and json.loads(record.read_text()) == now:
            print(f"{program.parts[-3]}: {program.name} was built from this source already.")
        else:
            sys.exit(f"linked-programs: {program} wasn't linked again, and isn't known to be of this source. "
                     f"Delete {program.parent} and build again.")


if __name__ == "__main__":
    if len(sys.argv) < 4:
        sys.exit(__doc__)
    main(*sys.argv[1:])
