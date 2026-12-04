#!/bin/sh
# Generate the native box's route table and human-readable route catalogue.
# There is no source build of the frozen box or its bridge.
set -eu
cd "$(dirname "$0")/.."
case "${1:-}" in
    "") [ "$#" -eq 0 ] || exit 2 ;;
    --if-needed) [ "$#" -eq 1 ] || exit 2 ;;
    *) echo "Usage: scripts/build-built.sh [--if-needed]" >&2; exit 2 ;;
esac
# Cargo handles freshness of the source table and exporter.
exec scripts/route-shapes.sh
