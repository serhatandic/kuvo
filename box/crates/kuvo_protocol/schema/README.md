# Route schema

The baseline route declarations were imported from the last shared route
schema. The Rust build applies its native route declarations and feature
additions to this baseline. Run `scripts/route-shapes.sh` to export the effective
table and reference; neither the export nor the generated Rust types is source.

Route descriptions and area headings live in `route-docs.json`; these are
documentation, not a second shape declaration.

Ambiguous union alternatives have source-only `label` and `shape` entries.
Their labels are part of the generated Rust API and never appear on the wire.
Historical labels are kept fixed; choose semantic names for new alternatives.
