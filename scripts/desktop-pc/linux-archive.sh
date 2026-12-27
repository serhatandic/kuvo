#!/bin/bash
# Packs the app people download on Linux, from a folder named `kuvo` that holds the app (`kuvo`) and
# the signed box release it carries (`box-release`): adds what else a version is, from <source>.
#   linux-archive.sh <source checkout> <folder>/kuvo <commit> <archive.tar.gz>
set -euo pipefail
umask 022
(($# == 4)) || { echo 'Usage: linux-archive.sh source folder/kuvo commit archive.tar.gz' >&2; exit 2; }
source=$1 folder=$2 commit=$3 archive=$4
[[ "$(basename "$folder")" == kuvo && -f "$folder/kuvo" && -f "$folder/box-release/boxes.json" ]] || { echo "No app and release in $folder." >&2; exit 2; }
cp "$source/gpui/scripts/linux/install-unpacked.sh" "$folder/install.sh"
cp "$source/box/crates/kuvo_installed_app/src/linux/launcher.sh" "$folder/launcher"
sips -Z 512 "$source/mac/AppIcon.icon/Assets/artwork-light.png" --out "$folder/kuvo.png" >/dev/null
printf '%s\n' "$commit" > "$folder/built-from"
chmod 755 "$folder" "$folder/box-release" "$folder/kuvo" "$folder/install.sh" "$folder/launcher"
chmod 644 "$folder/kuvo.png" "$folder/built-from"
# (No owners, and nothing only a Mac knows.)
COPYFILE_DISABLE=1 tar --no-xattrs --no-mac-metadata --format ustar --uid 0 --gid 0 --uname "" --gname "" -czf "$archive" -C "$(dirname "$folder")" kuvo
python3 "$(dirname "$0")/../release-modes.py" "$archive"
