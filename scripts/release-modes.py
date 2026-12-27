"""Check the modes people get, including archive headers before extraction can mask them."""
from pathlib import Path
import stat
import subprocess
import sys
import tarfile
import tempfile
import zipfile

# Programs by name, so a missing execute bit can't turn a program into a data file.
PROGRAMS = {"kuvo", "Sparkle", "Autoupdate", "kuvo-install", "kuvo-install-bin",
            "install.sh", "launcher", "kuvo-npx", "kuvo-wake", "node"}
# Per-account files in rust-box-files.mjs and the stored bridge. Only at these exact pack paths.
PRIVATE = {"bin/" + name for name in (
    ".kuvo-start-keeper", "kuvo-launch", "kuvo-start", "kuvo-setsid", "kuvo-switch-from-beta",
    "kuvo-box", "kuvo-keeper", "kuvo-box.exe", "kuvo-keeper.exe", "kuvo-starter.exe")}


def check(name, mode, directory, box=False):
    path = Path(name)
    program = path.parent.name == "MacOS" or path.suffix == ".exe" or path.name in PROGRAMS
    expected = 0o755 if directory or program else 0o644
    if box and not directory:
        if str(path) in PRIVATE:
            expected = 0o700
        elif str(path) == "bin/kuvo-link.js":
            expected = 0o600
    if stat.S_IMODE(mode) != expected:
        yield f"{name} is {stat.S_IMODE(mode):04o}, expected {expected:04o}"


def tree(path):
    mode = path.lstat().st_mode
    if stat.S_ISLNK(mode):
        return
    yield from check(path, mode, stat.S_ISDIR(mode))
    if stat.S_ISDIR(mode):
        for child in path.iterdir():
            yield from tree(child)


def problems(path):
    yield from tree(path)
    if path.name.endswith((".tar.gz", ".tar.gz.new")):
        with tarfile.open(path, "r:gz") as packed:
            for entry in packed:
                if not (entry.issym() or entry.islnk()):
                    yield from check(entry.name, entry.mode, entry.isdir(), path.name.startswith("box-"))
    elif path.suffix == ".zip":
        with zipfile.ZipFile(path) as packed:
            for entry in packed.infolist():
                mode = entry.external_attr >> 16
                if not stat.S_ISLNK(mode):
                    yield from check(entry.filename, mode, entry.is_dir())
    elif path.suffix == ".dmg":
        with tempfile.TemporaryDirectory() as mount:
            subprocess.run(["hdiutil", "attach", "-readonly", "-nobrowse", "-owners", "on",
                            "-mountpoint", mount, path], check=True, stdout=subprocess.DEVNULL)
            try:
                yield from tree(Path(mount))
            finally:
                subprocess.run(["hdiutil", "detach", mount], check=True, stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    for file in map(Path, sys.argv[1:]):
        errors = list(problems(file))
        if errors:
            sys.exit(f"Wrong permissions in {file}:\n" + "\n".join(errors[:5]))
