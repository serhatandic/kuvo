#!/bin/sh
# A throwaway predecessor for rehearsing the original transition on localhost.
set -eu
case "$2" in http://127.0.0.1:*/download/v*) ;; *) exit 2 ;; esac
version=0.8.0-beta.49
pack=box-$version.tar.gz
tar -czf "$1/$pack" -C box/resources/shared engine-pin.json
node -e 'const pin = require("./box/resources/shared/engine-pin.json");
console.log(JSON.stringify({version: process.argv[1], engine: pin.version}));' "$version" > "$1/bridge-box.json"
KUVO_BOX_SPREADS=1 node scripts/sign-box.mjs "$version" "$1/$pack" "$2/$pack" "$1/bridge-box.json" > "$1/bridge.json"
