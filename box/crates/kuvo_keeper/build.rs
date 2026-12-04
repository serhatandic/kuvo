// The release's independent keeper must carry the same build stamp as its resident.
fn main() {
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");
    if let Ok(commit) = std::env::var("GITHUB_SHA")
        && commit.len() >= 12
        && commit.bytes().all(|b| b.is_ascii_hexdigit())
    {
        println!("cargo:rustc-env=KUVO_BUILD_COMMIT={}", &commit[..12]);
    }
}
