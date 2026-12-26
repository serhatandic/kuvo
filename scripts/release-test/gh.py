#!/usr/bin/env python3
"""Only the gh operations used by ship, backed by a loopback site's files."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys

home = Path(__file__).resolve().parent
metadata = home/"releases.json"
releases = json.loads(metadata.read_text()) if metadata.exists() else {}
downloads = home/"site/download"
args = sys.argv[1:]
group, verb = args[:2]
failure = os.getenv("FAIL") or ""
before = metadata.read_bytes() if metadata.exists() else b"{}"
late = home/"late.json"


def value(flag):
    return args[args.index(flag) + 1]


def git(ref):
    return subprocess.check_output(["git", "rev-parse", ref], text=True).strip()


def change():
    """Each change is noted, and a run can be cut off just before or just after its n-th (CUT=before:2)."""
    with (home/"changes").open("a") as log:
        print(*[Path(a).name for a in args if a.startswith("/") or not a.startswith("-")][:4], file=log)


def cut(when):
    at, _, count = os.getenv("CUT", "").partition(":")
    if at == when and count:
        file = home/"changes-of-run"
        done = len(file.read_text()) if file.exists() else 0
        if when == "after":
            file.write_text("." * (done + 1))
        if done + 1 == int(count):
            os.kill(os.getppid(), signal.SIGKILL)
            sys.exit(1)
        if when == "before":
            file.write_text("." * (done + 1))


if (home/"offline").exists():
    sys.exit("error connecting to api.github.com")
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
        # (GitHub makes a release's tag as it's published.)
        tag = verb.rsplit("/", 1)[1]
        tags = json.loads((home/"tags.json").read_text()) if (home/"tags.json").exists() else {}
        if tag in releases and not releases[tag]["draft"]:
            tags.setdefault(tag, releases[tag]["target_commitish"])
        print(json.dumps([dict(ref="refs/tags/"+tag, object=dict(sha=tags[tag]))] if tag in tags else []))
    elif verb.endswith("/releases/latest"):
        if failure == "latest-access":
            sys.exit(1)
        latest = releases[(home/"site/latest/download").resolve().name]
        print(json.dumps(dict(latest, immutable=failure == "immutable")))
    elif "/releases?" in verb:
        if failure == "publish-plan":
            sys.exit(1)
        # (The record can be a moment behind the last change.)
        if late.exists():
            releases = json.loads(late.read_text())
            late.unlink()
        print(json.dumps([list(releases.values())]))
    else:
        sys.exit(2)
    sys.exit()

if verb != "download":
    cut("before")
    change()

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
        releases[tag]["prerelease"] = "--prerelease" in args and failure != "stable-after-all"
        if "--latest" in args or failure == "latest-moves":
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
        # (An id is never given twice, also not a deleted file's.)
        ids = home/"last-id"
        ident = int(ids.read_text()) + 1 if ids.exists() else 1
        ids.write_text(str(ident))
        assets.append(dict(name=file.name, id=ident, size=file.stat().st_size,
                           digest="sha256:"+hashlib.sha256(file.read_bytes()).hexdigest(), state="uploaded"))
        if failure == "wrong:"+file.name:
            assets[-1]["digest"] = "sha256:"+"0"*64
        if failure == "unsummed":
            assets[-1]["digest"] = None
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
if verb != "download":
    if failure == "late":
        late.write_bytes(before)
    cut("after")
