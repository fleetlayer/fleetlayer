// The commit a build is made from, for `fleetlayer_protocol::build`: `FLEETLAYER_COMMIT` when the build sets it
// (release builds, CI's builds of main, scripts/build-images and deploy/Dockerfile do), else what `git archive` wrote
// into COMMIT (export-subst in .gitattributes: a build from an archive, whoever made it), else `unknown`. Not read from
// git on its own: a commit that changed every build would recompile every crate after each commit on a build server.
fn main() {
    println!("cargo:rerun-if-env-changed=FLEETLAYER_COMMIT");
    println!("cargo:rerun-if-changed=COMMIT");
    let from_env = std::env::var("FLEETLAYER_COMMIT").unwrap_or_default();
    let from_archive = std::fs::read_to_string("COMMIT").unwrap_or_default();
    let ok = |c: &str| (7..=40).contains(&c.len()) && c.chars().all(|x| x.is_ascii_hexdigit());
    let commit = [from_env.trim(), from_archive.trim()].into_iter().find(|c| ok(c));
    let short = commit.map_or("unknown".to_string(), |c| c[..c.len().min(12)].to_ascii_lowercase());
    println!("cargo:rustc-env=FLEETLAYER_BUILD_COMMIT={short}");
}
