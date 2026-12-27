#!/usr/bin/env python3
"""Writes a release's install.ps1, the script https://kuvo.run/install.ps1 hands out, beside its setups.

    scripts/windows-installer.py <folder> [--from <address>] [--stand-in <version>]

<folder> holds KuvoSetup-x64.exe and KuvoSetup-arm64.exe as scripts/build-desktop-pc.sh makes them, both
of one version. That, their sizes and their SHA-256 are written into gpui/scripts/windows/install.ps1
(docs/architecture/windows-app.md). --stand-in takes any two programs in their place, as that version:
for a test. <address> is where the setups are downloaded from: the release's own tag, whose files never
change, by default.
"""
import argparse, hashlib, pathlib, re, sys

RELEASES = "https://github.com/serhatandic/kuvo/releases/download"
TEMPLATE = pathlib.Path(__file__).resolve().parent.parent / "gpui/scripts/windows/install.ps1"


def main():
    asked = argparse.ArgumentParser(usage=__doc__)
    asked.add_argument("folder", type=pathlib.Path)
    asked.add_argument("--from", dest="address")
    asked.add_argument("--stand-in", dest="version")
    asked = asked.parse_args()
    said, versions = {}, set()
    for kind in ("x64", "arm64"):
        data = (asked.folder / f"KuvoSetup-{kind}.exe").read_bytes()
        # (The app a setup carries, as payload.rs packs it: a line naming its version, then zstd.)
        carried = re.search(rb"kuvo-app/1 (\S+) \d+\n\x28\xb5\x2f\xfd", data)
        if not asked.version and not carried:
            sys.exit(f"KuvoSetup-{kind}.exe carries no app")
        versions.add(asked.version or carried[1].decode())
        said[f"SUM_{kind.upper()}"] = hashlib.sha256(data).hexdigest()
        said[f"BYTES_{kind.upper()}"] = str(len(data))
    if len(versions) != 1:
        sys.exit(f"The setups aren't one release's: {', '.join(sorted(versions))}")
    version = versions.pop()
    address = (asked.address or f"{RELEASES}/v{version}").rstrip("/")
    if not re.fullmatch(r"\d+\.\d+\.\d+(-[A-Za-z0-9.-]+)?", version) or not re.fullmatch(r"https?://[A-Za-z0-9.:/_-]+", address):
        sys.exit(f"Not a release's version or address: {version}, {address}")
    said |= {"VERSION": version, "FROM": address}
    text = TEMPLATE.read_text("ascii")
    for name, value in said.items():
        if text.count(f"'@{name}@'") != 1:
            sys.exit(f"gpui/scripts/windows/install.ps1 should name @{name}@ once")
        text = text.replace(f"'@{name}@'", f"'{value}'")
    if re.search(r"@[A-Z0-9_]+@", text):
        sys.exit("gpui/scripts/windows/install.ps1 names something this doesn't write")
    written = asked.folder / "install.ps1"
    new = written.with_name("install.ps1.new")
    new.write_text(text, "ascii")
    new.chmod(0o644)
    new.replace(written)
    print(f"{written}: Kuvo {version}, from {address}")


main()
