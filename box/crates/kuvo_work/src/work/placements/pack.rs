//! A project packed to be copied to another of your computers, and unpacked there.

/// Folders that are made again by building, or kept as caches: never copied, whatever git says.
const SKIPPED: [&str; 16] = [
    "node_modules", "target", "build", "dist", ".venv", "venv", "__pycache__", ".cache", ".next",
    ".nuxt", ".gradle", ".turbo", ".parcel-cache", ".pytest_cache", ".mypy_cache", "DerivedData",
];

/// Whether a folder of this name is never copied.
pub fn skipped(name: &str) -> bool {
    SKIPPED.contains(&name)
}
