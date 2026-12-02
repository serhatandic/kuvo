# Stand-in HTTPS provider only

These public test certificates and the deliberately public leaf private key are
used only by the Marketplace OAuth scenario. The fixture HTTP client trusts
the test CA only in that test; the running box never loads it. The certificates
name localhost, and the CA signing key is not included.
