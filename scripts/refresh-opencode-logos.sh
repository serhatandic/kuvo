#!/bin/sh
# Refresh the offline OpenCode Settings catalogue from models.dev. Requires curl and Python 3.
set -eu
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl -fsSL --retry 2 https://models.dev/api.json -o "$tmp/api.json"
python3 - "$tmp" <<'PY'
import json, pathlib, re, sys
folder = pathlib.Path(sys.argv[1])
ids = json.loads((folder / "api.json").read_bytes())
if not ids or not all(re.fullmatch(r"[a-z0-9][-a-z0-9_.]*", key) for key in ids):
    sys.exit("Unexpected models.dev provider IDs")
# models.dev serves its generic mark for an unrecognised ID.
with (folder / "downloads").open("w") as config:
    for key in [*sorted(ids), "_fallback"]:
        print(f'url = "https://models.dev/logos/{key}.svg"', file=config)
        print(f'output = "{key}.svg"', file=config)
PY
(cd "$tmp" && curl -fsSL --parallel --parallel-max 8 --retry 2 --fail-early -K downloads)
python3 - "$tmp" <<'PY'
import pathlib, sys, xml.etree.ElementTree as xml
source = pathlib.Path(sys.argv[1])
dest = pathlib.Path("gpui/assets/marks/opencode")
files = sorted(source.glob("*.svg"))
for file in files:
    if xml.parse(file).getroot().tag != "{http://www.w3.org/2000/svg}svg":
        sys.exit(f"Invalid SVG for {file.stem}")
dest.mkdir(exist_ok=True)
for file in files:
    lines = file.read_bytes().rstrip().splitlines()
    (dest / file.name).write_bytes(b"\n".join(line.rstrip() for line in lines) + b"\n")
for old in dest.glob("*.svg"):
    if not (source / old.name).exists():
        old.unlink()
print(f"{len(files)} logos, {sum((dest / file.name).stat().st_size for file in files)} bytes")
PY
