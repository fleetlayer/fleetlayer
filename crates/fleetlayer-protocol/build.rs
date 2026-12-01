// The commit a build is made from, for `fleetlayer_protocol::build`: `FLEETLAYER_COMMIT` when the build sets it
// (release builds, CI's builds of main, scripts/build-images and deploy/Dockerfile do), else `unknown`. Not read from
// git on its own: a commit that changed every build would recompile every crate after each commit on a build server.
fn main() {
    println!("cargo:rerun-if-env-changed=FLEETLAYER_COMMIT");
    let commit = std::env::var("FLEETLAYER_COMMIT").unwrap_or_default();
    let commit = commit.trim();
    let ok = (7..=40).contains(&commit.len()) && commit.chars().all(|c| c.is_ascii_hexdigit());
    let short = if ok { &commit[..commit.len().min(12)] } else { "unknown" };
    println!("cargo:rustc-env=FLEETLAYER_BUILD_COMMIT={}", short.to_ascii_lowercase());
}
