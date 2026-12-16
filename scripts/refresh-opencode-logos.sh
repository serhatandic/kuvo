#!/bin/sh
# Refresh the shared provider logos from models.dev. Requires curl, Python 3 and Cargo.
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
files = sorted(source.glob("*.svg"))
def prepare(file):
    root = xml.parse(file).getroot()
    if root.tag != "{http://www.w3.org/2000/svg}svg":
        sys.exit(f"Invalid SVG for {file.stem}")
    svg = file.read_text()
    # A file with explicit dimensions may omit the view box used for optical sizing.
    if "viewBox" not in root.attrib:
        width, height = float(root.attrib["width"]), float(root.attrib["height"])
        svg = svg.replace("<svg ", f'<svg viewBox="0 0 {width:g} {height:g}" ', 1)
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

for file in files:
    file.write_text(prepare(file))
PY
# Fit the downloaded artwork to the same optical size as the existing picker marks.
(cd gpui && ../scripts/cargo-locked.sh run -p kuvo_ui --example normalize_marks -- "$tmp")
dest=gpui/assets/marks/providers
mkdir -p "$dest"
# Marks kept by hand instead of from models.dev; refreshing never writes over them.
# AI21 is no longer in models.dev's catalogue.
keep=" ai21.svg "
for file in "$tmp"/*.svg; do
    name=$(basename "$file")
    case "$keep" in *" $name "*) continue ;; esac
    cp "$file" "$dest/$name"
done
for old in "$dest"/*.svg; do
    name=$(basename "$old")
    case "$keep" in *" $name "*) continue ;; esac
    if [ ! -f "$tmp/$name" ]; then
        rm "$old"
    fi
done
wc -c "$dest"/*.svg | tail -1
