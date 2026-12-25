# Stand-in HTTPS provider only

These public test certificates and the deliberately public leaf private key are
used only by the Marketplace OAuth scenario and, as a company's own authority,
by the updater's tests (`kuvo_keeper/src/fetch.rs`). The fixture HTTP client
trusts the test CA only in those tests. The disposable process conformance scenario
can opt in with a box compiled with `agent-runtime-fixture` and
`KUVO_TEST_MARKETPLACE_TLS=1`, in an isolated vault fixture home. Normal builds
never load it. The certificates
name localhost, and the CA signing key is not included.
