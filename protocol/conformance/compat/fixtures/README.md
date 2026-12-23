Synthetic layout-23 home and storage oracle captured from commit 1788be3c4 using `protocol/conformance/compat/storage-golden.mjs`.
The stored archive is immutable; tests unpack into private scratch directories (the recorded root was `/tmp/kc-ppVRln`).

The two files in `proposals/` came from the Rust resident at `d372927885` using the scripted agent
from `bot-proposals.test.mjs` as `ses_golden`. It renamed the captured bot from Notes to Golden Bot
with `bot_change` and proposed Scout with `bot_propose`. Only the top-level `at` changes on replay.

`bridge-kuvo-install` is the installer the app carried beside the stored 0.8.0-beta.49 bridge, unchanged (commit 2206cf7f1, `box/src/install/kuvo-install`). Today's installer takes only Rust releases; a historical release is installed by its own.
