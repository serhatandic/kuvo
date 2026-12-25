#!/usr/bin/env python3
"""Writes a release's install.sh, the script https://kuvo.run/install.sh hands out, beside its files.

    scripts/linux-installer.py <folder> [--from <address>] [--only x86_64|aarch64] [--mac <zip> [--unsigned-mac]] [--stand-in]

<folder> holds Kuvo-linux-x86_64.tar.gz and Kuvo-linux-aarch64.tar.gz as scripts/build-desktop-pc.sh
makes them. Their version (the one their box release is signed for), sizes and SHA-256 are written into
gpui/scripts/linux/install.sh, so a release is these three files and no web page names any of them
(docs/architecture/linux-app.md). Both have to be there, of one version and built from one commit;
--only writes one for a single processor, and --stand-in takes a script in place of the app: for a test.
--mac names the Mac's app as it's published (app-<version>-aarch64-apple-darwin.zip), signed: the script
then installs that too. Until it's signed there's none, and the script says so on a Mac. A test's
isn't signed with Kuvo's Developer ID (--unsigned-mac, or --stand-in).
Ends with 3 where the two archives aren't one release's.

<address> is where the two archives are downloaded from: the release's own tag, whose files never
change, by default. Never the channel's (`beta`), where they'd change one at a time.
"""
import argparse, base64, hashlib, json, pathlib, plistlib, re, sys, tarfile, zipfile

RELEASES = "https://github.com/serhatandic/kuvo/releases/download"
TEMPLATE = pathlib.Path(__file__).resolve().parent.parent / "gpui/scripts/linux/install.sh"
# Kuvo's Developer ID, as scripts/helper-requirement.sh has it.
TEAM = "C8Y523R7T5"
PROCESSORS = {"x86_64": 0x3E, "aarch64": 0xB7}
PROGRAMS = ("kuvo/kuvo", "kuvo/box-release/kuvo-install-bin")
FILES = (*PROGRAMS, "kuvo/launcher", "kuvo/kuvo.png", "kuvo/install.sh", "kuvo/built-from", "kuvo/box-release/boxes.json", "kuvo/box-release/kuvo-install")


def read(archive, processor, stand_in):
    """What one archive is: its version, the commit it's built from, its sizes and SHA-256."""
    found, unpacked, server = {}, 0, 0
    with tarfile.open(archive, "r:gz") as packed:
        for entry in packed:
            name = entry.name.rstrip("/")
            if not (entry.isfile() or entry.isdir()) or name.startswith("/") or ".." in name.split("/") or name.split("/")[0] != "kuvo":
                sys.exit(f"{archive.name} holds something an install can't take: {entry.name}")
            unpacked += entry.size
            server += entry.size if name.startswith("kuvo/box-release/") else 0
            if name in FILES:
                executable = name in PROGRAMS
                if executable and not entry.mode & 0o100:
                    sys.exit(f"{archive.name}: {name} can't be run")
                found[name] = packed.extractfile(entry).read(64 if executable else -1)
    for name in FILES:
        if name not in found:
            sys.exit(f"{archive.name} has no {name}")
    for name in PROGRAMS:
        header = found[name]
        if stand_in and name == "kuvo/kuvo" and header[:2] == b"#!":
            continue
        if header[:4] != b"\x7fELF" or int.from_bytes(header[18:20], "little") != PROCESSORS[processor]:
            sys.exit(f"{archive.name}: {name} isn't a program for Linux on {processor}")
    manifest = json.loads(base64.b64decode(json.loads(found["kuvo/box-release/boxes.json"])["manifest"]))
    data = archive.read_bytes()
    return {"version": manifest["version"], "commit": found["kuvo/built-from"].decode().strip(), "sum": hashlib.sha256(data).hexdigest(), "bytes": len(data), "unpacked": unpacked, "server": server}


def read_mac(archive, version, stand_in):
    """What install.sh says of the Mac's app."""
    with zipfile.ZipFile(archive) as packed:
        about = plistlib.loads(packed.read("Kuvo.app/Contents/Info.plist"))
        unpacked = sum(entry.file_size for entry in packed.infolist())
    if about["CFBundleShortVersionString"] != version:
        sys.exit(f"{archive.name} is Kuvo {about['CFBundleShortVersionString']}, not {version}")
    if archive.name != f"app-{version}-aarch64-apple-darwin.zip":
        sys.exit(f"{archive.name} isn't the name the script downloads")
    data = archive.read_bytes()
    return {"SUM_MAC": hashlib.sha256(data).hexdigest(), "BYTES_MAC": str(len(data)), "UNPACKED_MAC": str(unpacked),
            "NEEDS_MAC": about.get("LSMinimumSystemVersion", "26.0"), "TEAM_MAC": "" if stand_in else TEAM}


def main():
    asked = argparse.ArgumentParser(usage=__doc__)
    asked.add_argument("folder", type=pathlib.Path)
    asked.add_argument("--from", dest="address")
    asked.add_argument("--only", choices=PROCESSORS)
    asked.add_argument("--mac", type=pathlib.Path)
    asked.add_argument("--unsigned-mac", action="store_true", help="a test release's: signed, but not with the Developer ID")
    asked.add_argument("--stand-in", action="store_true")
    asked = asked.parse_args()
    files = {processor: read(asked.folder / f"Kuvo-linux-{processor}.tar.gz", processor, asked.stand_in) for processor in ([asked.only] if asked.only else PROCESSORS)}
    for what in ("version", "commit"):
        if len({each[what] for each in files.values()}) != 1:
            print(f"The archives aren't one release's: each has its own {what} ({', '.join(each[what] for each in files.values())})", file=sys.stderr)
            sys.exit(3)
    version = next(iter(files.values()))["version"]
    address = asked.address or f"{RELEASES}/v{version}"
    if not re.fullmatch(r"\d+\.\d+\.\d+(-[A-Za-z0-9.-]+)?", version) or not re.fullmatch(r"https?://[A-Za-z0-9.:/_-]+", address):
        sys.exit(f"Not a release's version or address: {version}, {address}")
    said = {"VERSION": version, "FROM": address.rstrip("/")}
    for processor in PROCESSORS:
        for what in ("sum", "bytes", "unpacked", "server"):
            said[f"{what}_{processor}".upper()] = str(files[processor][what]) if processor in files else ("" if what == "sum" else "0")
    said |= read_mac(asked.mac, version, asked.stand_in or asked.unsigned_mac) if asked.mac else {"SUM_MAC": "", "BYTES_MAC": "0", "UNPACKED_MAC": "0", "NEEDS_MAC": "26.0", "TEAM_MAC": TEAM}
    text = TEMPLATE.read_text()
    for name, value in said.items():
        if text.count(f"'@{name}@'") != 1:
            sys.exit(f"gpui/scripts/linux/install.sh should name @{name}@ once")
        text = text.replace(f"'@{name}@'", f"'{value}'")
    if re.search(r"@[A-Z0-9_]+@", text):
        sys.exit("gpui/scripts/linux/install.sh names something this doesn't write")
    written = asked.folder / "install.sh"
    new = written.with_name("install.sh.new")
    new.write_text(text)
    new.chmod(0o755)
    new.replace(written)
    print(f"{written}: Kuvo {version}, from {said['FROM']}")


main()
