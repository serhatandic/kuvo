# Released Mac conformance fixtures

The tagged machine and Mac scenarios use the link bundles already shipped in the tagged releases.
No source build is needed. Run targeted cases with the native program:

```sh
KUVO_BOX_BIN=box/target/debug/kuvo-box node --test protocol/conformance/compat.test.mjs
```

Set `KUVO_CONFORMANCE_BRIDGE` to a folder containing the signed older release's
`boxes.json` and named archive to run scenarios that need the older wire codec or
bridge. `KUVO_CONFORMANCE_BUN` names the runtime for scenarios that actually run
that released program. The release is only read, and its members are extracted
after checking its signature and archive digest.

The layout-23 home and its storage oracle are captured in [fixtures](fixtures/README.md).
Each scenario extracts a private copy; the Rust storage and backup tests read the
original captured bytes. The former source-driven golden writer is retained in
the historical commit, and is no longer executed during tests. The recorded
home covers the stored-format inventory in [current-families.md](current-families.md).

`node protocol/conformance/compat/generate.mjs --releases` produces only the
tagged releases from their already shipped bundles. Without that flag it also
extracts the fixed layout-23 capture. Tagged release generation and the Mac move
scenarios still require the tagged source snapshots, for Swift Codable types,
and on macOS the system tools used by those scenarios.
