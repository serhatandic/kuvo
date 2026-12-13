# Contributing to the catalog

Suggest changes in a [Kuvo issue](https://github.com/serhatandic/kuvo/issues).
Describe the entry, its publisher and how you would use it. For integrations,
link to the publisher’s MCP documentation and logo guidance. As elsewhere in
[Kuvo](../CONTRIBUTING.md), only maintainers make changes. Keep credentials
and customer data out of issues and catalog files.

## Prepare a revision

1. Edit the [source files](README.md). Give each entry a stable `id` matching
   its folder name and unique within its list. Check the fields against
   [Kuvo’s catalog parser](../box/crates/kuvo_services/src/marketplace/catalog.rs).
   For a [bot example](../box/test/fixtures/marketplace/agent.json), see the
   test fixture. Check that each bot’s `apps` and `skills` name existing IDs,
   especially after removing an integration or skill.
2. Raise the top-level `revision` in [build.ts](build.ts) above every previously
   published or bundled revision for any change, including edits and removals.
   An entry’s `version` alone cannot trigger a refresh.
3. From the repository root, rebuild and check the snapshot with Bun.

```sh
bun catalog/build.ts
bun catalog/build.ts --check
account/scripts/kuvo-marketplace check catalog/index.json
scripts/cargo-box.sh test -p kuvo_services --test marketplace_skills_integrations bundled_catalog_png
```

Both Bun commands read the manifests and assets and check folder IDs. `--check`
compares the expected bytes with `catalog/index.json` without writing it.
The publish command checks download limits and IDs. The Rust test runs the bundled
snapshot through the Marketplace routes and checks which items are offered.
Review the diff and commit the source changes, `catalog/build.ts` and
`catalog/index.json` together.

## Publish separately

On the VPS, from the repository root with the maintenance command installed,
`kuvo-marketplace check catalog/index.json` checks the file size, JSON structure,
format and IDs without publishing. It does not check revision order.

Once publication is approved, `kuvo-marketplace publish catalog/index.json`
checks the file, saves the previous snapshot and replaces the served file.
`kuvo-marketplace rollback` restores the previous file on the server. To reach
computers that already saved a newer revision, rebuild the restored content
with a higher revision and publish it through the same process.
