# Route schema

The baseline route declarations were imported from the last shared route
schema. The Rust build applies its native route declarations and feature
additions to this baseline. Run `scripts/route-shapes.sh` to export the effective
table and reference; neither the export nor the generated Rust types is source.

Each method and path in `route-docs.json` declares `relayBytes`, the largest
answer expected by another computer. Give a positive byte count or `"file"`
for a file the person explicitly requests. A stream declares a size per update.
The build reads that field into `Route.relay`. Handwritten routes set the same
field directly.

A route whose query names a folder or a file says so in `paths`, by the value's
name: `"paths": {"directory": "place"}`, or `"projectKey"` for a project as the
session lists key it. Only these may hold a backslash, so a route that forgets it
refuses every folder on a Windows computer. A developer build refuses it on every
computer, with the name of the route and the value.

The descriptions and area headings are for documentation. See
[relay traffic](../../../../docs/architecture/relay-traffic.md) for the
measurements and the test that checks every route.

Ambiguous union alternatives have source-only `label` and `shape` entries.
Their labels are part of the generated Rust API and never appear on the wire.
Historical labels are kept fixed; choose semantic names for new alternatives.
