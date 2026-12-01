//! What a build is: Fleetlayer's version and the commit it was built from (`FLEETLAYER_COMMIT` at build time, else
//! `unknown`). Every binary reports both, so a fleet that follows main can tell one build of a version from the next.

/// The version of this release of Fleetlayer.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The commit this build was made from (up to 12 hex digits), or `unknown`.
pub const COMMIT: &str = env!("FLEETLAYER_BUILD_COMMIT");

/// The commit, when the build knows it.
pub fn commit() -> Option<&'static str> {
    (COMMIT != "unknown").then_some(COMMIT)
}

/// `0.4.25 (abc1234def56)`, or `0.4.25 (unknown)`: what `--version` prints after the program's name.
pub const VERSION_LINE: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("FLEETLAYER_BUILD_COMMIT"), ")");

#[cfg(test)]
mod tests {
    #[test]
    fn the_version_line_names_the_commit_or_says_it_isnt_known() {
        let line = super::VERSION_LINE;
        assert!(line.starts_with(super::VERSION), "{line}");
        assert!(line.ends_with(&format!("({})", super::commit().unwrap_or("unknown"))), "{line}");
    }
}
