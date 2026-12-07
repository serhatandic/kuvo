#!/bin/sh
# Installs Kuvo from this unpacked folder, for the person running it; or removes it.
#   ./install.sh [--older]
#   ./install.sh --uninstall [--keep-data | --all-data]
# Most people run `curl -fsSL https://kuvo.run/install.sh | sh` instead, which downloads this folder,
# checks it and does the same.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
program=$here/box-release/kuvo-install-bin
[ -x "$program" ] || { echo 'Some of Kuvo’s files are missing here. Unpack the whole download, then run this again.' >&2; exit 1; }
case "${1:-}" in
    --uninstall) shift; exec "$program" uninstall-linux "$@" ;;
    '' | --older) exec "$program" install-app "$here" "$@" ;;
    *) echo 'Usage: ./install.sh [--older], or ./install.sh --uninstall [--keep-data | --all-data]' >&2; exit 2 ;;
esac
