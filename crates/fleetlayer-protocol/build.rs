// The commit a build is made from, for `fleetlayer_protocol::build`: `FLEETLAYER_COMMIT` when the build sets it
// (release builds, CI's builds of main, scripts/build-images and deploy/Dockerfile do), else what `git archive` wrote
// into COMMIT (export-subst in .gitattributes: a build from an archive, whoever made it), else `unknown`. Not read from
// git on its own: a commit that changed every build would recompile every crate after each commit on a build server.
//
// And the contract registry: contracts.toml, checked and turned into `fleetlayer_protocol::contract::CONTRACTS`; and
// the copy deck: copy.toml, turned into `fleetlayer_protocol::copy`.
#[path = "src/copy_gen.rs"]
#[allow(dead_code, reason = "build.rs uses only the Rust half; the copy tests use the Swift and Kotlin halves")]
mod copy_gen;

fn main() {
    println!("cargo:rerun-if-env-changed=FLEETLAYER_COMMIT");
    println!("cargo:rerun-if-changed=COMMIT");
    let from_env = std::env::var("FLEETLAYER_COMMIT").unwrap_or_default();
    let from_archive = std::fs::read_to_string("COMMIT").unwrap_or_default();
    let ok = |c: &str| (7..=40).contains(&c.len()) && c.chars().all(|x| x.is_ascii_hexdigit());
    let commit = [from_env.trim(), from_archive.trim()].into_iter().find(|c| ok(c));
    let short = commit.map_or("unknown".to_string(), |c| c[..c.len().min(12)].to_ascii_lowercase());
    println!("cargo:rustc-env=FLEETLAYER_BUILD_COMMIT={short}");

    println!("cargo:rerun-if-changed=contracts.toml");
    let text = std::fs::read_to_string("contracts.toml").expect("contracts.toml");
    let out = match registry(&text) {
        Ok(code) => code,
        Err(e) => panic!("contracts.toml: {e}"),
    };
    let path = std::path::Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR")).join("contracts.rs");
    std::fs::write(path, out).expect("writing contracts.rs");

    println!("cargo:rerun-if-changed=copy.toml");
    println!("cargo:rerun-if-changed=src/copy_gen.rs");
    let deck = std::fs::read_to_string("copy.toml").expect("copy.toml");
    let code = match copy_gen::parse(&deck) {
        Ok(t) => copy_gen::rust(&t),
        Err(e) => panic!("copy.toml: {e}"),
    };
    let path = std::path::Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR")).join("copy.rs");
    std::fs::write(path, code).expect("writing copy.rs");
}

fn kebab(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn int(v: Option<&toml::Value>, what: &str) -> Result<u32, String> {
    let n = v.and_then(toml::Value::as_integer).ok_or(format!("{what} must be a whole number"))?;
    u32::try_from(n).ok().filter(|n| *n >= 1).ok_or(format!("{what} must be 1 or more"))
}

fn registry(text: &str) -> Result<String, String> {
    let table: toml::Table = text.parse().map_err(|e| format!("{e}"))?;
    if let Some(k) = table.keys().find(|k| *k != "contract") {
        return Err(format!("unknown key {k}"));
    }
    let contracts = table.get("contract").and_then(toml::Value::as_table).ok_or("no [contract.*] tables")?;
    let mut code = String::from("pub static CONTRACTS: &[Contract] = &[\n");
    for (name, c) in contracts {
        let c = c.as_table().ok_or(format!("contract.{name} isn't a table"))?;
        if !kebab(name) {
            return Err(format!("contract name {name} isn't lower-case-with-hyphens"));
        }
        for k in c.keys() {
            if !["summary", "stability", "version", "oldest", "released", "capabilities"].contains(&k.as_str()) {
                return Err(format!("contract.{name}: unknown key {k}"));
            }
        }
        let summary = c.get("summary").and_then(toml::Value::as_str).ok_or(format!("contract.{name}: no summary"))?;
        let stability = match c.get("stability").and_then(toml::Value::as_str) {
            Some("alpha") => "Alpha",
            Some("beta") => "Beta",
            Some("stable") => "Stable",
            _ => return Err(format!("contract.{name}: stability must be alpha, beta or stable")),
        };
        let version = int(c.get("version"), &format!("contract.{name}.version"))?;
        let oldest = int(c.get("oldest"), &format!("contract.{name}.oldest"))?;
        if oldest > version {
            return Err(format!("contract.{name}: oldest ({oldest}) is above version ({version})"));
        }
        let mut released = Vec::new();
        if let Some(r) = c.get("released") {
            let r = r.as_table().ok_or(format!("contract.{name}.released must be a table"))?;
            for (v, rel) in r {
                let v: u32 = v.parse().map_err(|_| format!("contract.{name}.released: {v} isn't a version"))?;
                if v == 0 || v > version {
                    return Err(format!("contract.{name}.released: version {v} isn't between 1 and {version}"));
                }
                let rel =
                    rel.as_str().ok_or(format!("contract.{name}.released.{v} must be a release like \"0.5.0\""))?;
                released.push((v, rel.to_string()));
            }
        }
        released.sort();
        let mut caps = Vec::new();
        for cap in c.get("capabilities").and_then(toml::Value::as_array).map(Vec::as_slice).unwrap_or_default() {
            let cap = cap.as_table().ok_or(format!("contract.{name}: a capability must be a table"))?;
            for k in cap.keys() {
                if !["name", "since", "deprecated", "removed", "pinned"].contains(&k.as_str()) {
                    return Err(format!("contract.{name}: a capability has unknown key {k}"));
                }
            }
            let cname = cap
                .get("name")
                .and_then(toml::Value::as_str)
                .ok_or(format!("contract.{name}: a capability has no name"))?;
            let unstable = cname.strip_prefix("fleetlayer.dev/unstable/");
            if !kebab(unstable.unwrap_or(cname)) {
                return Err(format!("contract.{name}: capability {cname} isn't lower-case-with-hyphens"));
            }
            if caps.iter().any(|(n, ..): &(String, u32, Option<u32>, Option<u32>, bool)| n == cname) {
                return Err(format!("contract.{name}: capability {cname} is listed twice"));
            }
            let since = int(cap.get("since"), &format!("contract.{name}: {cname}'s since"))?;
            if since > version {
                return Err(format!("contract.{name}: {cname} is since {since}, past version {version}"));
            }
            let opt =
                |k: &str| cap.get(k).map(|v| int(Some(v), &format!("contract.{name}: {cname}'s {k}"))).transpose();
            let (deprecated, removed) = (opt("deprecated")?, opt("removed")?);
            if deprecated.is_some_and(|d| d < since)
                || removed.is_some_and(|r| r <= since || deprecated.is_some_and(|d| r < d))
            {
                return Err(format!("contract.{name}: {cname}'s since, deprecated and removed are out of order"));
            }
            let pinned = match cap.get("pinned") {
                None => false,
                Some(v) => v.as_bool().ok_or(format!("contract.{name}: {cname}'s pinned must be true or false"))?,
            };
            caps.push((cname.to_string(), since, deprecated, removed, pinned));
        }
        code.push_str(&format!(
            "    Contract {{ name: {name:?}, summary: {summary:?}, stability: Stability::{stability}, version: {version}, oldest: {oldest},\n        released: &["
        ));
        for (v, r) in &released {
            code.push_str(&format!("({v}, {r:?}), "));
        }
        code.push_str("],\n        capabilities: &[");
        for (n, s, d, r, p) in &caps {
            code.push_str(&format!(
                "Capability {{ name: {n:?}, since: {s}, deprecated: {d:?}, removed: {r:?}, pinned: {p} }}, "
            ));
        }
        code.push_str("] },\n");
    }
    code.push_str("];\n");
    Ok(code)
}
