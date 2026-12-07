//! A count on a browser tab's icon and in its title, as Gmail draws its unread count: a plain ES module with no
//! dependencies (`tab-badge.js`), for a Rust web service to serve as a static asset. A JavaScript app installs the
//! same files as the npm package `@fleetlayer/tab-badge` (this folder's `package.json`); see `README.md`.

/// The module: serve it as `text/javascript` and `import { setTabBadge } from "<its path>"`.
pub const JS: &str = include_str!("../tab-badge.js");

/// The module's TypeScript types.
pub const TYPES: &str = include_str!("../tab-badge.d.ts");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_what_the_types_declare() {
        for name in ["badgeLabel", "badgedTitle", "badgedIcon", "setTabBadge"] {
            assert!(JS.contains(&format!("export function {name}(")) || JS.contains(&format!("export async function {name}(")), "{name}");
            assert!(TYPES.contains(&format!("export function {name}(")), "{name}");
        }
    }
}
