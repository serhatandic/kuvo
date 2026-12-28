"""Share only the finished files used by Mac test rounds. Never share Cargo targets."""
import fcntl
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

DEBUG = Path("box/target/debug")
BUILDS = {
    "routes": (["scripts/build-built.sh"], [
        Path("protocol/vectors/routes/shapes/answers.json"),
        Path("protocol/vectors/routes/features.json"), Path("protocol/ROUTES.md")]),
    "box": (["scripts/cargo-box.sh", "build", "--locked", "-p", "kuvo-box", "-p", "kuvo_keeper"],
            [DEBUG / name for name in ("kuvo-box", "kuvo-keeper", "kuvo-starter",
                                       "kuvo-app-stand-in", "kuvo-updater-stand-in")]),
    "fixture": (["scripts/cargo-box.sh", "build", "--locked", "-p", "kuvo-box", "--bin",
                 "kuvo-box", "--features", "agent-runtime-fixture", "--jobs", "2"], [DEBUG / "kuvo-box"]),
}


def digest(file):
    h = hashlib.sha256()
    with file.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def key(head, command):
    if subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip() != head:
        sys.exit("Checkout changed during the round.")
    if subprocess.check_output(["git", "status", "--porcelain", "--", "box", "protocol", "scripts", "CHANGELOG.md"]):
        sys.exit("Round inputs differ from the pinned checkout.")
    # No raw environment values in the cache. Cargo reads config from ancestors
    # of the workspace and from CARGO_HOME, which can differ between checkouts.
    settings = {k: v for k, v in os.environ.items() if k.startswith(
        ("CARGO_", "RUST", "CC", "CXX", "AR_", "CFLAGS", "CXXFLAGS", "SDKROOT", "MACOSX_",
         "DEVELOPER_DIR", "KUVO_APP_VERSION", "GITHUB_SHA", "KUVO_SHARED_CARGO"))}
    box = Path("box").resolve()
    folders = [Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))]
    folders.extend(p / ".cargo" for p in (box, *box.parents))
    configs = [digest(f) for p in folders for f in (p / "config.toml", p / "config") if f.is_file()]
    tools = [subprocess.check_output([name, "-vV"], cwd=box, text=True) for name in ("rustc", "cargo")]
    return hashlib.sha256(json.dumps([head, command, settings, configs, tools], sort_keys=True).encode()).hexdigest()


def verify(folder, files):
    try:
        manifest = json.loads((folder / "ready").read_bytes())
        return all((folder / f.name).stat().st_size and digest(folder / f.name) == manifest[f.name]
                   for f in files)
    except (OSError, KeyError, ValueError, TypeError):
        return False


def restore(folder, files):
    for file in files:
        file.parent.mkdir(parents=True, exist_ok=True)
        # Replace rather than overwrite. Cargo may have linked the old executable.
        with tempfile.TemporaryDirectory(dir=file.parent) as scratch:
            copy = Path(scratch) / file.name
            shutil.copy2(folder / file.name, copy)
            os.replace(copy, file)


def prune(root):
    # Two recent snapshots per kind. An active consumer or writer keeps its
    # entry. The small, fixed set of locks lives outside the evicted folders.
    with (root / ".prune").open("a") as guard:
        fcntl.flock(guard, fcntl.LOCK_EX)
        entries = (p for p in root.iterdir() if len(p.name) == 64 and p.is_dir())
        for old in sorted(entries, key=lambda p: p.stat().st_mtime, reverse=True)[2:]:
            with (root / old.name[:2]).open("a") as lock:
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    continue
                shutil.rmtree(old)


def prepare(kind, head):
    command, files = BUILDS[kind]
    if kind != "routes" and os.environ.get("SNAP") == "0":
        # In the live checkout only Cargo, under its writer lock, may replace a program.
        key(head, command)
        sys.exit(subprocess.call(command))
    root = Path.home() / ".kuvo-code-build" / "test-rounds" / kind
    root.mkdir(parents=True, exist_ok=True)
    ident = key(head, command)
    folder = root / ident
    # Equal requests pick the same lock. No lane is held while waiting.
    # A killed writer leaves no ready file. The next request builds afresh.
    with (root / ident[:2]).open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        folder.mkdir(exist_ok=True)
        if verify(folder, files):
            if key(head, command) != ident:
                sys.exit("Build inputs changed while waiting.")
            if kind != "routes" and shutil.disk_usage(root).free < 20 * 1024**3:
                sys.exit("Not enough free disk space to restore test programs (need 20 GiB).")
            restore(folder, files)
            print(f"Reused {kind} for {head}")
        else:
            (folder / "ready").unlink(missing_ok=True)
            status = subprocess.call(command)
            if status:
                sys.exit(status)
            if key(head, command) != ident:
                sys.exit("Build inputs changed before publication.")
            if kind != "routes" and shutil.disk_usage(root).free < 20 * 1024**3 + sum(f.stat().st_size for f in files):
                print("Skipping cache to preserve 20 GiB free space.")
                return
            manifest = {}
            for file in files:
                if not file.stat().st_size or (kind != "routes" and not os.access(file, os.X_OK)):
                    sys.exit(f"Missing build output {file}")
                copy = folder / file.name
                shutil.copy2(file, copy)
                manifest[file.name] = digest(copy)
            (folder / "ready").write_text(json.dumps(manifest))
        os.utime(folder, None)
    prune(root)


if __name__ == "__main__":
    prepare(*sys.argv[1:])
