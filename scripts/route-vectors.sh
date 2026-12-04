#!/bin/sh
# Copy native release catalogs into the route scenarios' input format.
set -eu
cd "$(dirname "$0")/.."
[ "$#" -eq 0 ] || exit 2
node --input-type=module - <<'EOF_NODE'
import fs from "node:fs";
for (const name of ["integrations.json", "mcp-catalog.json"]) {
  const source = JSON.parse(fs.readFileSync("box/resources/catalogs/" + name));
  fs.writeFileSync("box/test/fixtures/routes/box/" + name, JSON.stringify(source, null, 2) + "\n");
}
EOF_NODE
