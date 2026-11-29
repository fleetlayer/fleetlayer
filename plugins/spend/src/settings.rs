//! The spend settings file (`~/.config/fleetlayer/spend.yaml` by default): the accounts to read and the budgets per
//! purpose. Adding an account is a few lines; there will be many (one cloud account per purpose).
//!
//! ```yaml
//! accounts:
//!   - name: aws-prod                      # unique: letters, digits, - and _
//!     provider: aws                       # aws, digitalocean, openai, anthropic, hetzner-cloud or fixed
//!     label: DocSpring production         # what people read (default: the name)
//!     tags: [production]                  # its purposes; a blend at the top level gets several
//!     credentials: ~/.config/fleetlayer/secrets/aws-prod.env   # written by the 1Password plugin
//!     aws_account: "123456789012"         # optional: one linked account of an organisation
//!   - name: chatgpt-pro
//!     provider: fixed                     # no API: a monthly amount
//!     label: ChatGPT Pro
//!     tags: [agents]
//!     monthly: 200
//!     currency: USD
//! budgets:
//!   - { tag: ci, monthly: 300, currency: EUR }
//! ```

use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Provider {
    Aws,
    Digitalocean,
    Openai,
    Anthropic,
    HetznerCloud,
    Fixed,
}

impl Provider {
    pub fn word(self) -> &'static str {
        match self {
            Provider::Aws => "aws",
            Provider::Digitalocean => "digitalocean",
            Provider::Openai => "openai",
            Provider::Anthropic => "anthropic",
            Provider::HetznerCloud => "hetzner-cloud",
            Provider::Fixed => "fixed",
        }
    }

    /// What the account's spend is for, unless the settings say otherwise.
    fn default_category(self) -> &'static str {
        match self {
            Provider::Openai | Provider::Anthropic => "ai",
            Provider::Fixed => "other",
            _ => "machines",
        }
    }

    /// How often to ask. AWS charges for each Cost Explorer request, and its figures change a few times a day.
    pub fn default_every(self) -> SignedDuration {
        match self {
            Provider::Aws => SignedDuration::from_hours(6),
            Provider::Fixed => SignedDuration::from_hours(24),
            _ => SignedDuration::from_hours(1),
        }
    }

    /// The variables its credentials file must hold.
    pub fn needs(self) -> &'static [&'static str] {
        match self {
            Provider::Aws => &["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY"],
            Provider::Digitalocean => &["DIGITALOCEAN_TOKEN"],
            Provider::Openai => &["OPENAI_ADMIN_KEY"],
            Provider::Anthropic => &["ANTHROPIC_ADMIN_KEY"],
            Provider::HetznerCloud => &["HCLOUD_TOKEN"],
            Provider::Fixed => &[],
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    accounts: Vec<RawAccount>,
    #[serde(default)]
    budgets: Vec<Budget>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAccount {
    name: String,
    provider: Provider,
    label: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    category: Option<String>,
    credentials: Option<PathBuf>,
    monthly: Option<f64>,
    currency: Option<String>,
    budget: Option<f64>,
    every: Option<String>,
    aws_account: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    pub tag: String,
    pub monthly: f64,
    pub currency: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    pub name: String,
    pub provider: Provider,
    pub label: String,
    pub tags: Vec<String>,
    /// `ai`, `machines` or `other`.
    pub category: String,
    pub credentials: Option<PathBuf>,
    /// For `fixed`: the amount each month.
    pub monthly: Option<f64>,
    pub currency: Option<String>,
    pub budget: Option<f64>,
    pub every: SignedDuration,
    pub aws_account: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    pub accounts: Vec<Account>,
    pub budgets: Vec<Budget>,
}

fn slug(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn currency(s: &str) -> bool {
    s.len() == 3 && s.chars().all(|c| c.is_ascii_uppercase())
}

/// `30m`, `6h`, `1d`.
fn duration(s: &str) -> Result<SignedDuration, String> {
    let s = s.trim();
    let (n, unit) = s.split_at(s.len().saturating_sub(1));
    let n: i64 = n.parse().map_err(|_| format!("'{s}' isn't a duration: use m, h or d, as in 6h"))?;
    let secs = match unit {
        "m" => n * 60,
        "h" => n * 3600,
        "d" => n * 86_400,
        _ => return Err(format!("'{s}' isn't a duration: use m, h or d, as in 6h")),
    };
    if secs < 15 * 60 {
        return Err(format!("'{s}' is too often: at least 15m"));
    }
    Ok(SignedDuration::from_secs(secs))
}

fn expand(home: &Path, p: PathBuf) -> PathBuf {
    match p.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => p,
    }
}

/// Read a settings file's text, every problem at once, one per line.
pub fn parse(text: &str, home: &Path) -> Result<Settings, String> {
    if text.trim().is_empty() {
        return Ok(Settings::default());
    }
    let file: File = yaml_serde::from_str(text).map_err(|e| e.to_string())?;
    let mut problems = vec![];
    let mut accounts: Vec<Account> = vec![];
    for raw in file.accounts {
        let name = raw.name.clone();
        match account(raw, home) {
            Ok(a) if accounts.iter().any(|x| x.name == a.name) => {
                problems.push(format!("account '{name}': named twice"))
            }
            Ok(a) => accounts.push(a),
            Err(e) => problems.push(format!("account '{name}': {e}")),
        }
    }
    for b in &file.budgets {
        if !slug(&b.tag) {
            problems.push(format!("budget '{}': a tag is letters, digits, - and _", b.tag));
        }
        if !(b.monthly.is_finite() && b.monthly >= 0.0) || !currency(&b.currency) {
            problems.push(format!("budget '{}': monthly is zero or more, currency a code such as EUR", b.tag));
        }
    }
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    Ok(Settings { accounts, budgets: file.budgets })
}

fn account(raw: RawAccount, home: &Path) -> Result<Account, String> {
    if !slug(&raw.name) {
        return Err("a name is letters, digits, - and _ (at most 64)".into());
    }
    if let Some(t) = raw.tags.iter().find(|t| !slug(t)) {
        return Err(format!("tag '{t}': letters, digits, - and _"));
    }
    let category = raw.category.unwrap_or_else(|| raw.provider.default_category().into());
    if !matches!(category.as_str(), "ai" | "machines" | "other") {
        return Err(format!("category: ai, machines or other, not '{category}'"));
    }
    if let Some(c) = raw.currency.as_deref().filter(|c| !currency(c)) {
        return Err(format!("currency: a three-letter code such as EUR or USD, not '{c}'"));
    }
    if raw.budget.is_some_and(|b| !(b.is_finite() && b >= 0.0)) {
        return Err("budget: zero or more".into());
    }
    match raw.provider {
        Provider::Fixed => {
            if !raw.monthly.is_some_and(|m| m.is_finite() && m >= 0.0) || raw.currency.is_none() {
                return Err("a fixed account needs monthly (an amount) and currency".into());
            }
            if raw.credentials.is_some() {
                return Err("a fixed account reads no API, so it takes no credentials".into());
            }
        }
        p => {
            if raw.credentials.is_none() {
                return Err(format!("credentials: the file its key is in (needs {})", p.needs().join(" and ")));
            }
            if raw.monthly.is_some() {
                return Err("monthly is for fixed accounts".into());
            }
        }
    }
    if raw.aws_account.is_some() && raw.provider != Provider::Aws {
        return Err("aws_account is for aws accounts".into());
    }
    if let Some(id) = raw.aws_account.as_deref().filter(|id| id.len() != 12 || !id.chars().all(|c| c.is_ascii_digit()))
    {
        return Err(format!("aws_account: a 12-digit account ID, not '{id}'"));
    }
    let every = match raw.every.as_deref() {
        Some(e) => duration(e)?,
        None => raw.provider.default_every(),
    };
    Ok(Account {
        label: raw.label.unwrap_or_else(|| raw.name.clone()),
        name: raw.name,
        provider: raw.provider,
        tags: raw.tags,
        category,
        credentials: raw.credentials.map(|p| expand(home, p)),
        monthly: raw.monthly,
        currency: raw.currency,
        budget: raw.budget,
        every,
        aws_account: raw.aws_account,
    })
}

/// `KEY=value` lines (the 1Password plugin's env files), with `#` comments and optional quotes.
pub fn read_env(text: &str) -> std::collections::HashMap<String, String> {
    text.lines()
        .filter_map(|l| {
            let l = l.trim();
            if l.starts_with('#') {
                return None;
            }
            let (k, v) = l.strip_prefix("export ").unwrap_or(l).split_once('=')?;
            let v = v.trim();
            // Quoted, with either quote; unquoted, a ` #` starts a comment.
            let v = match (v.chars().next(), v.chars().last()) {
                (Some(q @ ('"' | '\'')), Some(e)) if v.len() >= 2 && e == q => v[1..v.len() - 1].to_string(),
                _ => v.split(" #").next().unwrap_or(v).trim().to_string(),
            };
            Some((k.trim().to_string(), v))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"
accounts:
  - name: aws-prod
    provider: aws
    label: DocSpring production
    tags: [production]
    credentials: ~/.config/fleetlayer/secrets/aws-prod.env
  - name: chatgpt-pro
    provider: fixed
    tags: [agents]
    monthly: 200
    currency: USD
budgets:
  - { tag: ci, monthly: 300, currency: EUR }
"#;

    #[test]
    fn a_few_lines_per_account() {
        let s = parse(GOOD, Path::new("/home/a")).unwrap();
        assert_eq!(s.accounts.len(), 2);
        let aws = &s.accounts[0];
        assert_eq!(aws.credentials.as_deref(), Some(Path::new("/home/a/.config/fleetlayer/secrets/aws-prod.env")));
        assert_eq!((aws.category.as_str(), aws.every), ("machines", SignedDuration::from_hours(6)));
        assert_eq!(s.accounts[1].label, "chatgpt-pro");
        assert_eq!(s.budgets[0].tag, "ci");
    }

    #[test]
    fn every_problem_at_once() {
        let bad = r#"
accounts:
  - { name: a, provider: aws }
  - { name: b, provider: fixed, monthly: 10 }
  - { name: c, provider: aws, credentials: /x, aws_account: "12" }
  - { name: "d d", provider: fixed, monthly: 1, currency: USD }
  - { name: e, provider: fixed, monthly: 1, currency: USD, tags: ["two words"] }
  - { name: e, provider: fixed, monthly: 1, currency: USD }
  - { name: e, provider: fixed, monthly: 1, currency: USD }
"#;
        let e = parse(bad, Path::new("/")).unwrap_err();
        for want in [
            "'a': credentials",
            "'b': a fixed account",
            "'c': aws_account",
            "'d d'",
            "tag 'two words'",
            "'e': named twice",
        ] {
            assert!(e.contains(want), "{want} in {e}");
        }
        assert!(parse("accounts:\n  - { name: x, provider: gcp }\n", Path::new("/")).is_err());
    }

    #[test]
    fn env_files() {
        let e = read_env(
            "# written by fleetlayer\nAWS_ACCESS_KEY_ID=AKIA1  # the key\nexport AWS_SECRET_ACCESS_KEY=\"s=1\"\nX='y z'\n",
        );
        assert_eq!(e["X"], "y z");
        assert_eq!(e["AWS_ACCESS_KEY_ID"], "AKIA1");
        assert_eq!(e["AWS_SECRET_ACCESS_KEY"], "s=1");
    }
}
