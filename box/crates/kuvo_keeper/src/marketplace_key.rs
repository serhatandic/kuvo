//! The key the Marketplace list is signed with. Apart from the update keys: it can sign a list and
//! nothing else, and no release says anything about the list.
//!
//! This file stands alone, so the release scripts and their tests can compile it by itself. They
//! also read the two lines below as they are.

/// The raw 32-byte Ed25519 public half, base64 encoded. `scripts/make-marketplace-key.sh` prints
/// the one to put here.
pub const MARKETPLACE_KEY: &str = "quJk7DosqcpEetRCgGclAyh+6I5h+YTzI5yxyqrs6m0=";
/// A placeholder whose private half was thrown away. No release can be built with it.
pub const TEST_MARKETPLACE_KEY: &str = "quJk7DosqcpEetRCgGclAyh+6I5h+YTzI5yxyqrs6m0=";

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut at = 0;
    while at < a.len() && at < b.len() {
        if a[at] != b[at] {
            return false;
        }
        at += 1;
    }
    a.len() == b.len()
}

// scripts/rust-release.sh names the version it builds; a developer's build names none.
const _: () = assert!(
    option_env!("KUVO_APP_VERSION").is_none() || !same(MARKETPLACE_KEY, TEST_MARKETPLACE_KEY),
    "The Marketplace list's key is still the test key. Pin the real one before building a release."
);
