# The box

The native Rust program runs on each computer, independently of the desktop.
It owns agents, browser, setup, relay, storage and releases. The desktop asks it
through the shared protocol. See [the architecture](../docs/architecture/rust-box.md)
and [the protocol](../protocol/PROTOCOL.md).

## Building and testing

From the repository root, build with `scripts/cargo-box.sh build -p kuvo-box`.
Run selected scenarios through `scripts/test-box.sh -p <crate> --test <scenario>`.
Conformance uses the native executable, Node, and scratch homes:

```sh
scripts/route-shapes.sh
KUVO_BOX_BIN=box/target/debug/kuvo-box KUVO_CONFORMANCE_BRIDGE=/path/to/stored/bridge \
  node --test protocol/conformance/two-boxes.test.mjs
```

The route schema and feature list live in `crates/kuvo_protocol`. The build
creates Rust types from them; the exporter writes the route table and readable
reference. Never edit the exported files. Platform scripts, browser data, and
release catalogs live in `resources/`; the release packager takes them directly.

`scripts/rust-release.sh <version> <bridge-folder>` stages native target programs
and a separately signed, stored transition release for older computers. Release
packaging does not compile or bundle the frozen implementation. See
[releases](../docs/releases.md) and [compatibility fixtures](../protocol/conformance/compat/README.md).
