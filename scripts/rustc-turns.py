#!/usr/bin/env python3
"""The turns of scripts/rustc-in-turn.sh, which says what they're for and what's set for them.

    python3 -I scripts/rustc-turns.py link|large <compiler and its arguments>
    python3 -I scripts/rustc-turns.py failed <answer> <compiler and its arguments>

Each compile has a file of its own in the turns' folder, locked for as long as it lives, whose name
says what it is and whether it waits or runs. One that was killed leaves a file nobody has locked,
and the next to look removes it. All of them look, and change a name, one at a time (`guard`).
"""
import contextlib
import fcntl
import os
from pathlib import Path
import subprocess
import sys
import time


def argument(command, name):
    return next((value for flag, value in zip(command, command[1:]) if flag == name), "")


def what(command):
    return f"{argument(command, '--crate-name')} for {argument(command, '--target') or 'the tools of the build'}"


def limits():
    """How many final links, and how many of all the large compiles, may run at once."""
    memory = os.environ.get("KUVO_MEMORY_GB")
    if not memory:
        memory = int(subprocess.check_output(["/usr/sbin/sysctl", "-n", "hw.memsize"])) // 1024**3
    # (10.5 GB measured for the arm64 Mac's and Linux x64's link, and room for what else runs.)
    links = max(1, int(memory) // 14)
    return links, max(2, links)


def may_run(mine, waiting, running, links, most):
    """Whether it's this one's turn. Each is (kind, place of its system, when it came, process)."""
    linking = sum(kind == "link" for kind, *_ in running)
    before = [other for other in waiting if other[0] == mine[0] and other[1:] < mine[1:]]
    if mine[0] == "link":
        return not before and linking < links and len(running) < most
    # (A turn is kept for each link that waits and has the memory to run.)
    kept = min(links - linking, sum(kind == "link" for kind, *_ in waiting))
    return not before and len(running) < most - kept


@contextlib.contextmanager
def guard(turns):
    with open(turns / "guard", "w") as file:
        fcntl.flock(file, fcntl.LOCK_EX)
        yield


def others(turns, mine):
    """The compiles that wait and those that run, without this one."""
    found = {"wait": [], "run": []}
    for path in turns.glob("*-*-*-*-*"):
        if path == mine:
            continue
        with open(path) as file:
            try:
                fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                state, kind, *numbers = path.name.split("-")
                found[state].append((kind, *map(int, numbers)))
            else:
                path.unlink()
    return found["wait"], found["run"]


def failed(command, answer):
    """Notes a compile that failed. (Not a build script's trial of the compiler, which may fail.)"""
    record = os.environ.get("KUVO_FAILED_COMPILES")
    if record and any(part.startswith("--json=") for part in command):
        with open(record, "a") as file:
            file.write(what(command) + (f" (ended by signal {answer - 128})" if answer > 128 else "") + "\n")


def compile_in_turn(kind, command):
    turns = Path(os.environ["KUVO_BIG_TURNS"])
    record = Path(os.environ.get("KUVO_FAILED_COMPILES") or os.devnull)
    order = os.environ.get("KUVO_BUILD_ORDER", "").split()
    target = argument(command, "--target")
    mine = (kind, order.index(target) + 1 if target in order else 0, time.time_ns(), os.getpid())
    name = "-".join(map(str, mine))
    links, most = limits()
    with guard(turns):
        held = open(turns / f"wait-{name}", "w")
        fcntl.flock(held, fcntl.LOCK_EX)
    path = Path(held.name)
    try:
        while True:
            # (Cargo waits for all it started: a link begun now would hide the failure for ten minutes.)
            if record.exists() and record.read_text():
                print(f"{what(command)}: not compiled, as another one failed.", file=sys.stderr)
                return 1
            with guard(turns):
                if may_run(mine, *others(turns, path), links, most):
                    path = path.rename(turns / f"run-{name}")
                    break
            time.sleep(0.2)
        # (Cargo's open files stay open: through two of them the compilers share out its jobs.)
        env = {**os.environ, "DYLD_LIBRARY_PATH": os.environ["KUVO_RUSTC_LIB"]}
        answer = subprocess.run(command, env=env, close_fds=False).returncode
        answer = answer if answer >= 0 else 128 - answer
        if answer:
            failed(command, answer)
        return answer
    finally:
        # (Another may just have listed this one, and is about to open its file.)
        with guard(turns):
            path.unlink()


if __name__ == "__main__":
    if sys.argv[1] == "failed":
        failed(sys.argv[3:], int(sys.argv[2]))
    else:
        sys.exit(compile_in_turn(sys.argv[1], sys.argv[2:]))
