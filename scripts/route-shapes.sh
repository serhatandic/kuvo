#!/bin/sh
# Export the effective Rust route schema and advertised features.
set -eu
cd "$(dirname "$0")/.."
[ "$#" -eq 0 ] || { echo "Usage: scripts/route-shapes.sh" >&2; exit 2; }
root=$PWD
exec scripts/cargo-box.sh run --locked -p kuvo_protocol --example export_routes -- "$root"
