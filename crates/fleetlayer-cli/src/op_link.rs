//! `fleetlayer secrets link op://vault/item/field`: the link that opens a 1Password item in the 1Password app (on a
//! Mac, on iOS, or in the browser where the app isn't installed), for a request that the person paste a secret into
//! it. The item is made first if it isn't there: a Secure Note with the field holding a placeholder, so the person
//! opens it, replaces the placeholder and saves.
//!
//! It runs this machine's own `op`, signed in however `op` is here: a service account (`OP_SERVICE_ACCOUNT_TOKEN`) or
//! the person's own sign-in (`--account` picks one of several). The link is built from IDs only, 1Password's private
//! link: `https://start.1password.com/open/i?a=<account>&v=<vault>&i=<item>&h=<host>`. A field's value is never
//! printed: `op item get`'s answer, which carries the values, is read only for the item's and its fields' names and
//! wiped from memory.

use std::process::Command;

use serde::Deserialize;
use zeroize::Zeroizing;

/// The value a new field starts with, for the person to replace.
pub const PLACEHOLDER: &str = "paste-the-value-here";

/// `op://vault/item/[section/]field`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub vault: String,
    pub item: String,
    pub section: Option<String>,
    pub field: String,
}

impl Target {
    pub fn parse(s: &str) -> Result<Target, String> {
        let bad = || format!("{s:?} isn't a 1Password reference to a field (op://vault/item/field)");
        let rest = s.strip_prefix("op://").ok_or_else(bad)?;
        if rest.contains('?') || rest.contains(char::is_control) {
            return Err(bad());
        }
        let parts: Vec<&str> = rest.split('/').collect();
        if !(3..=4).contains(&parts.len()) || parts.iter().any(|p| p.trim().is_empty()) {
            return Err(bad());
        }
        let (section, field) = match parts.len() {
            4 => (Some(parts[2].to_string()), parts[3]),
            _ => (None, parts[2]),
        };
        // op's assignment syntax gives `.`, `=`, `[` and `]` meanings, and `\` escapes them.
        if [&field, &section.as_deref().unwrap_or_default()].iter().any(|p| p.contains(['.', '=', '[', ']', '\\'])) {
            return Err(format!("{s:?}: a field or section name with . = [ ] or \\ in it can't be made here"));
        }
        Ok(Target { vault: parts[0].to_string(), item: parts[1].to_string(), section, field: field.to_string() })
    }

    /// The `op` assignment that adds the field as a concealed one with the placeholder.
    pub fn assignment(&self) -> String {
        match &self.section {
            Some(s) => format!("{s}.{}[password]={PLACEHOLDER}", self.field),
            None => format!("{}[password]={PLACEHOLDER}", self.field),
        }
    }

    pub fn reference(&self) -> String {
        match &self.section {
            Some(s) => format!("op://{}/{}/{s}/{}", self.vault, self.item, self.field),
            None => format!("op://{}/{}/{}", self.vault, self.item, self.field),
        }
    }
}

#[derive(Deserialize)]
struct WhoAmI {
    url: String,
    account_uuid: String,
}

#[derive(Deserialize)]
pub struct Named {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Deserialize)]
pub struct Field {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub section: Option<Named>,
}

#[derive(Deserialize)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub vault: Named,
    #[serde(default)]
    pub fields: Vec<Field>,
}

impl Item {
    /// Whether the item has the field (by label or ID; in the named section, when the reference names one).
    pub fn has(&self, t: &Target) -> bool {
        self.fields.iter().any(|f| {
            let named = f.label.as_deref() == Some(t.field.as_str()) || f.id == t.field;
            let in_section = match (&t.section, &f.section) {
                (None, _) => true,
                (Some(want), Some(s)) => s.label.as_deref() == Some(want.as_str()) || &s.id == want,
                (Some(_), None) => false,
            };
            named && in_section
        })
    }
}

/// 1Password's private link to an item: it opens in the 1Password app where it's installed, else on 1Password.com.
pub fn private_link(account_uuid: &str, account_url: &str, vault_id: &str, item_id: &str) -> String {
    let host = account_url.trim().trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/');
    format!("https://start.1password.com/open/i?a={account_uuid}&v={vault_id}&i={item_id}&h={host}")
}

/// What `link` did, for the person and for `--json`.
#[derive(Debug)]
pub struct Linked {
    pub link: String,
    pub vault: String,
    pub item: String,
    pub field: String,
    pub reference: String,
    pub created_item: bool,
    pub added_field: bool,
}

struct Op<'a> {
    bin: &'a str,
    account: Option<&'a str>,
}

impl Op<'_> {
    /// Runs `op` with `args`: its output (wiped when dropped), or its error in one line.
    fn run(&self, args: &[&str]) -> Result<Zeroizing<Vec<u8>>, String> {
        let mut cmd = Command::new(self.bin);
        cmd.args(args);
        if let Some(a) = self.account {
            cmd.args(["--account", a]);
        }
        let out = cmd.output().map_err(|e| format!("couldn't run {}: {e}. Is 1Password's CLI installed?", self.bin))?;
        if out.status.success() {
            return Ok(Zeroizing::new(out.stdout));
        }
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("no error message");
        // `[ERROR] 2026/12/07 14:24:14 "x" isn't an item …`: the message without op's prefix.
        let err = err.strip_prefix("[ERROR]").map(|e| e.trim().splitn(3, ' ').nth(2).unwrap_or(e)).unwrap_or(err);
        Err(err.trim().to_string())
    }

    fn item(&self, t: &Target) -> Result<Option<Item>, String> {
        match self.run(&["item", "get", &t.item, "--vault", &t.vault, "--format", "json"]) {
            Ok(out) => serde_json::from_slice(&out).map(Some).map_err(|e| format!("op item get's answer: {e}")),
            Err(e) if e.contains("isn't an item") => Ok(None),
            Err(e) => Err(e),
        }
    }
}

pub fn link(reference: &str, account: Option<&str>, create: bool, op_bin: &str) -> Result<Linked, String> {
    let t = Target::parse(reference)?;
    let op = Op { bin: op_bin, account };
    let who: WhoAmI = serde_json::from_slice(&op.run(&["whoami", "--format", "json"]).map_err(|e| {
        format!("op isn't signed in here ({e}): set OP_SERVICE_ACCOUNT_TOKEN, or sign in with `op signin`")
    })?)
    .map_err(|e| format!("op whoami's answer: {e}"))?;
    let (mut created_item, mut added_field) = (false, false);
    let item = match op.item(&t)? {
        Some(item) if item.has(&t) || !create => item,
        Some(item) => {
            let id = item.id.clone();
            let out = op.run(&["item", "edit", &id, "--vault", &item.vault.id, &t.assignment(), "--format", "json"])?;
            added_field = true;
            serde_json::from_slice(&out).map_err(|e| format!("op item edit's answer: {e}"))?
        }
        None if !create => return Err(format!("{reference}: there's no item {:?} in {:?}", t.item, t.vault)),
        None => {
            let out = op.run(&[
                "item",
                "create",
                "--vault",
                &t.vault,
                "--category",
                "Secure Note",
                "--title",
                &t.item,
                &t.assignment(),
                "--format",
                "json",
            ])?;
            created_item = true;
            serde_json::from_slice(&out).map_err(|e| format!("op item create's answer: {e}"))?
        }
    };
    if !create && !item.has(&t) {
        return Err(format!("{reference}: the item {:?} has no field {:?}", item.title, t.field));
    }
    Ok(Linked {
        link: private_link(&who.account_uuid, &who.url, &item.vault.id, &item.id),
        vault: item.vault.name.clone().unwrap_or_else(|| t.vault.clone()),
        item: item.title,
        field: t.field.clone(),
        reference: t.reference(),
        created_item,
        added_field,
    })
}

pub fn run(reference: &str, account: Option<&str>, create: bool, json: bool, op_bin: &str) -> anyhow::Result<i32> {
    let l = match link(reference, account, create, op_bin) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("fleetlayer: {e}");
            return Ok(1);
        }
    };
    if json {
        println!(
            "{}",
            serde_json::json!({"link": l.link, "vault": l.vault, "item": l.item, "field": l.field,
                "reference": l.reference, "created_item": l.created_item, "added_field": l.added_field})
        );
        return Ok(0);
    }
    println!("{}", l.link);
    let made = if l.created_item {
        format!("Made the item, with {PLACEHOLDER:?} in the field. ")
    } else if l.added_field {
        format!("Added the field, with {PLACEHOLDER:?} in it. ")
    } else {
        String::new()
    };
    eprintln!("{made}Vault {}, item {}, field {} ({}).", l.vault, l.item, l.field, l.reference);
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_parse_with_and_without_a_section() {
        let t = Target::parse("op://agents/OpenAI/credential").unwrap();
        assert_eq!(
            (t.vault.as_str(), t.item.as_str(), t.section.as_deref(), t.field.as_str()),
            ("agents", "OpenAI", None, "credential")
        );
        assert_eq!(t.assignment(), "credential[password]=paste-the-value-here");
        let t = Target::parse("op://agents/Stripe key/live/secret key").unwrap();
        assert_eq!(t.section.as_deref(), Some("live"));
        assert_eq!(t.assignment(), "live.secret key[password]=paste-the-value-here");
        assert_eq!(t.reference(), "op://agents/Stripe key/live/secret key");
        for bad in
            ["agents/x/y", "op://agents/x", "op://a/b/c/d/e", "op://a//c", "op://a/b/c?attribute=otp", "op://a/b/c.d"]
        {
            assert!(Target::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_link_is_built_from_ids() {
        assert_eq!(
            private_link("ACCT", "https://team.1password.com/", "fejn", "bn43"),
            "https://start.1password.com/open/i?a=ACCT&v=fejn&i=bn43&h=team.1password.com"
        );
    }

    /// A fake `op`: answers whoami, an item get from `$FAKE_ITEM` (or "isn't an item"), and create/edit from
    /// `$FAKE_MADE`, and logs every call's arguments to `$FAKE_LOG`.
    fn fake_op(dir: &std::path::Path, item: Option<&str>, made: &str) -> String {
        let path = dir.join("op");
        let get = match item {
            Some(i) => format!("echo '{i}'"),
            None => r#"echo '[ERROR] 2026/12/07 14:24:14 "x" isn'"'"'t an item in the "v" vault.' >&2; exit 1"#.into(),
        };
        // Installed by a child process, never written by this one: a test thread forking while this process held the
        // file open for writing would leave that descriptor in its child, and running it fails with ETXTBSY.
        let src = dir.join("op.src");
        std::fs::write(
            &src,
            format!(
                "#!/bin/sh\necho \"$@\" >> {log}\ncase \"$1 $2\" in\n  'whoami --format') echo \
                 '{{\"url\":\"https://team.1password.com/\",\"account_uuid\":\"ACCT\"}}';;\n  'item get') {get};;\n  \
                 *) echo '{made}';;\nesac\n",
                log = dir.join("log").display()
            ),
        )
        .unwrap();
        assert!(
            std::process::Command::new("install").args(["-m", "755"]).arg(&src).arg(&path).status().unwrap().success()
        );
        path.display().to_string()
    }

    const MADE: &str = r#"{"id":"ITEM","title":"OpenAI","vault":{"id":"VAULT","name":"agents"},"fields":[{"id":"x","label":"credential","value":"paste-the-value-here"}]}"#;

    #[test]
    fn a_missing_item_is_made_as_a_note_with_the_placeholder() {
        let dir = tempfile::tempdir().unwrap();
        let op = fake_op(dir.path(), None, MADE);
        let l = link("op://agents/OpenAI/credential", None, true, &op).unwrap();
        assert_eq!(l.link, "https://start.1password.com/open/i?a=ACCT&v=VAULT&i=ITEM&h=team.1password.com");
        assert!(l.created_item && !l.added_field);
        let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
        assert!(
            log.contains(
                "item create --vault agents --category Secure Note --title OpenAI \
                 credential[password]=paste-the-value-here --format json"
            ),
            "{log}"
        );
        // With --no-create, a missing item is an error.
        assert!(link("op://agents/OpenAI/credential", None, false, &op).unwrap_err().contains("no item"));
    }

    #[test]
    fn an_item_with_the_field_is_left_alone_and_a_missing_field_is_added() {
        let dir = tempfile::tempdir().unwrap();
        let op = fake_op(dir.path(), Some(MADE), MADE);
        let l = link("op://agents/OpenAI/credential", Some("team"), true, &op).unwrap();
        assert!(!l.created_item && !l.added_field);
        let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
        assert!(!log.contains("edit") && !log.contains("create"), "{log}");
        assert!(log.contains("whoami --format json --account team"), "{log}");
        let l = link("op://agents/OpenAI/token", None, true, &op).unwrap();
        assert!(l.added_field && l.field == "token");
        let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
        assert!(log.contains("item edit ITEM --vault VAULT token[password]=paste-the-value-here"), "{log}");
        assert!(link("op://agents/OpenAI/token", None, false, &op).unwrap_err().contains("no field"));
    }
}
