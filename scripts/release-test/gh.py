#!/usr/bin/env python3
"""Only the gh operations used by ship, backed by a loopback site's files."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

home = Path(__file__).resolve().parent
metadata = home/"releases.json"
releases = json.loads(metadata.read_text()) if metadata.exists() else {}
downloads = home/"site/download"
args = sys.argv[1:]
group, verb = args[:2]
failure = os.getenv("FAIL")


def value(flag):
    return args[args.index(flag) + 1]


def git(ref):
    return subprocess.check_output(["git", "rev-parse", ref], text=True).strip()


if group == "auth":
    sys.exit(int(failure == "auth"))
if group == "api" and verb != "-X":
    if verb.endswith("/kuvo"):
        print("HTTP/2 200")
        print("X-OAuth-Scopes:", "read:user" if failure == "scopes" else "repo, read:org")
        print()
        print(json.dumps(dict(permissions=dict(push=failure != "rights"))))
    elif "/commits/" in verb:
        print(json.dumps(dict(sha=git("HEAD"), commit=dict(tree=dict(
            sha="" if failure == "release-target" else git("HEAD^{tree}"))))))
    elif "/matching-refs/" in verb:
        print("[]")
    elif verb.endswith("/releases/latest"):
        if failure == "latest-access":
            sys.exit(1)
        latest = releases[(home/"site/latest/download").resolve().name]
        print(json.dumps(dict(latest, immutable=failure == "immutable")))
    elif "/releases?" in verb:
        if failure == "publish-plan":
            sys.exit(1)
        print(json.dumps([list(releases.values())]))
    else:
        sys.exit(2)
    sys.exit()

if group == "api":
    assert value("-X") == "PATCH"
    ident = int(value("PATCH").split("/")[-1])
    tag, asset = next((tag, a) for tag, release in releases.items() for a in release["assets"] if a["id"] == ident)
    name = value("-f").split("=")[1]
    assert not (downloads/tag/name).exists()
    (downloads/tag/asset["name"]).rename(downloads/tag/name)
    asset["name"] = name
else:
    assert group == "release"
    tag = args[2]
    folder = downloads/tag
    if verb == "create":
        folder.mkdir(parents=True)
        releases[tag] = dict(tag_name=tag, draft="--draft" in args, prerelease="--prerelease" in args,
                             target_commitish=value("--target"), assets=[])
    elif verb == "edit":
        assert "--draft=false" in args
        releases[tag]["draft"] = False
        if "--latest" in args:
            (home/"site/latest").mkdir(exist_ok=True)
            (home/"site/latest/download").unlink(missing_ok=True)
            (home/"site/latest/download").symlink_to(folder)
    elif verb == "upload":
        file = Path(args[3])
        assets = releases[tag]["assets"]
        if failure == "upload" and len(assets) == 2:
            sys.exit(1)
        assert not (folder/file.name).exists()
        shutil.copyfile(file, folder/file.name)
        ident = max((a["id"] for r in releases.values() for a in r["assets"]), default=0) + 1
        assets.append(dict(name=file.name, id=ident, size=file.stat().st_size,
                           digest="sha256:"+hashlib.sha256(file.read_bytes()).hexdigest(), state="uploaded"))
    elif verb == "delete-asset":
        name = args[3]
        (folder/name).unlink()
        releases[tag]["assets"] = [a for a in releases[tag]["assets"] if a["name"] != name]
        if failure == "interrupted" and tag == "v0.7.2" and name == "appcast.xml":
            metadata.write_text(json.dumps(releases))
            sys.exit(1)
    elif verb == "download":
        file = folder/value("--pattern")
        if not file.exists():
            sys.exit(1)
        shutil.copy(file, value("--dir"))
    else:
        sys.exit(2)
metadata.write_text(json.dumps(releases))
