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
import base64, pathlib, re, sys, xml.etree.ElementTree as xml
source = pathlib.Path(sys.argv[1])
dest = pathlib.Path("gpui/assets/marks/opencode")
files = sorted(source.glob("*.svg"))
def prepare(file):
    root = xml.parse(file).getroot()
    if root.tag != "{http://www.w3.org/2000/svg}svg":
        sys.exit(f"Invalid SVG for {file.stem}")
    svg = file.read_text()
    # GPUI scales to the requested width. Fit tall artwork inside the same square.
    if "viewBox" in root.attrib:
        _, _, width, height = map(float, root.get("viewBox").replace(",", " ").split())
        if height > width or root.get("width") != root.get("height"):
            start = svg.index("<svg")
            end = svg.index(">", start)
            tag = re.sub(r'\s+(width|height)="[^"]+"', "", svg[start:end])
            svg = svg[:start] + tag + ' width="24" height="24"' + svg[end:]
    # An opaque PNG on white (e.g. OrcaRouter) would tint as a solid rectangle.
    # Convert its inverse luminance to alpha for GPUI's monochrome renderer.
    for data in re.findall(r'data:image/png;base64,([^"]+)', svg):
        png = base64.b64decode(data)
        if png[25] in (0, 2, 3) and b"tRNS" not in png:
            svg = svg.replace("<image ", """<filter id="ink" color-interpolation-filters="sRGB">
  <feColorMatrix values="0 0 0 0 0  0 0 0 0 0  0 0 0 0 0  -0.213 -0.715 -0.072 0 1"/>
</filter><image filter="url(#ink)" """, 1)
            break
    return "\n".join(line.rstrip() for line in svg.rstrip().splitlines()) + "\n"

logos = {file.name: prepare(file) for file in files}
dest.mkdir(exist_ok=True)
for name, svg in logos.items():
    (dest / name).write_text(svg)
for old in dest.glob("*.svg"):
    if not (source / old.name).exists():
        old.unlink()
print(f"{len(files)} logos, {sum((dest / file.name).stat().st_size for file in files)} bytes")
PY
