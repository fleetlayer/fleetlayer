//! Redaction by shape: text that looks like a credential, whether or not anything delivered it. The exact-match
//! [`Scrubber`](crate::Scrubber) catches only values a node holds; a page in a shared browser can show any token (a
//! Slack app's OAuth page puts its bot token in a text box, an API keys page its keys), and those must not reach the
//! agent that asked for the page.
//!
//! Each match is replaced by `[REDACTED <kind>]`. Matched:
//!
//! - well-known prefixed tokens and keys (Slack, GitHub, GitLab, AWS access key IDs, Anthropic, OpenAI, Stripe,
//!   Google, npm, PyPI, SendGrid, Shopify, DigitalOcean, Hugging Face, Sentry, Linear, Notion, Telegram, Discord,
//!   1Password service accounts, Fleetlayer's own), Slack webhook URLs, JWTs and PEM private keys;
//! - by where it is, whatever its shape: the value of a `Cookie`, `Set-Cookie`, `Authorization` or
//!   `X-…-Token`/`-Key`/`-Secret` header, of a page's field labelled as a token, key, secret, password or credential
//!   (a Playwright snapshot's `- textbox "Bot token" [ref=e12]: …` line), and a password written into a link
//!   (between `://` and `@`);
//! - long random-looking strings: 40 or more base64 characters mixing upper case, lower case and digits, spread like
//!   random text ([`RANDOM`]). A link's path or a path is left alone, so document and file IDs in links still work; its
//!   query and fragment aren't. SSH public keys, key fingerprints and integrity hashes are left alone too.
//!
//! It goes by shape, so it can miss a value no rule describes (a short hex secret in an unlabelled field). A false
//! positive costs only a redacted string.

use std::borrow::Cow;
use std::sync::LazyLock;

use regex::{Regex, RegexSet};

/// The kind a long random-looking string is redacted as: the least certain rule, which callers may log rather than
/// alert on.
pub const RANDOM: &str = "long random string";

/// The text that stands in for a match: `[REDACTED <kind>]`.
pub fn placeholder(kind: &str) -> String {
    format!("[REDACTED {kind}]")
}

struct Rule {
    kind: &'static str,
    re: Regex,
    /// What a match becomes: the placeholder after the `keep` group, when the pattern has one.
    with: String,
}

/// Each rule: its kind, its pattern (a `keep` group is kept before the placeholder), and text that follows the
/// placeholder.
const PATTERNS: &[(&str, &str, &str)] = &[
    (
        "private key",
        r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----.*?-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----",
        "",
    ),
    // A key cut short, or one longer than the rule above reaches: its base64 lines.
    ("private key", r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----[A-Za-z0-9+/=\r\n\t ]*", ""),
    ("credentials in a link", r#"(?P<keep>\b[A-Za-z][A-Za-z0-9+.-]*://)[^/\s:@"'<>]+:[^/\s@"'<>]+@"#, "@"),
    ("Slack webhook", r"https://hooks\.slack\.com/(?:services|workflows|triggers)/[A-Za-z0-9/_-]{20,}", ""),
    ("Slack token", r"\bxox[abposre]-[A-Za-z0-9-]{10,}", ""),
    ("Slack token", r"\bxapp-[0-9]+-[A-Za-z0-9-]{10,}", ""),
    ("GitHub token", r"\bgh[pousr]_[A-Za-z0-9]{30,}", ""),
    ("GitHub token", r"\bgithub_pat_[A-Za-z0-9_]{40,}", ""),
    ("GitLab token", r"\bglpat-[A-Za-z0-9_-]{20,}", ""),
    ("AWS access key", r"\b(?:AKIA|ASIA|ABIA|ACCA)[0-9A-Z]{16}\b", ""),
    ("Anthropic key", r"\bsk-ant-[A-Za-z0-9_-]{20,}", ""),
    ("OpenAI key", r"\bsk-[A-Za-z0-9_-]{20,}", ""),
    ("Stripe key", r"\b(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}", ""),
    ("Stripe key", r"\bwhsec_[A-Za-z0-9]{24,}", ""),
    ("Google API key", r"\bAIza[0-9A-Za-z_-]{35}", ""),
    ("Google token", r"\bya29\.[0-9A-Za-z_-]{20,}", ""),
    ("Google client secret", r"\bGOCSPX-[A-Za-z0-9_-]{20,}", ""),
    ("npm token", r"\bnpm_[A-Za-z0-9]{36}", ""),
    ("PyPI token", r"\bpypi-[A-Za-z0-9_-]{50,}", ""),
    ("SendGrid key", r"\bSG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}", ""),
    ("Shopify token", r"\bshp(?:at|ss|ca|pa)_[A-Fa-f0-9]{32}", ""),
    ("DigitalOcean token", r"\bdo[opr]_v1_[a-f0-9]{64}", ""),
    ("Hugging Face token", r"\bhf_[A-Za-z0-9]{30,}", ""),
    ("Sentry token", r"\bsntr[ysu]_[A-Za-z0-9+/=_-]{30,}", ""),
    ("Linear key", r"\blin_(?:api|oauth)_[A-Za-z0-9]{30,}", ""),
    ("Notion token", r"\b(?:ntn|secret)_[A-Za-z0-9]{40,}", ""),
    ("Telegram bot token", r"\b[0-9]{8,10}:AA[A-Za-z0-9_-]{30,}", ""),
    ("Discord token", r"\b[MNO][A-Za-z0-9_-]{23,25}\.[A-Za-z0-9_-]{6}\.[A-Za-z0-9_-]{27,38}", ""),
    ("1Password token", r"\bops_[A-Za-z0-9_-]{40,}", ""),
    // The same shape as the fleetlayer-token rule in .betterleaks.toml (the repository's secret scan): change both together.
    ("Fleetlayer token", r"\bfl[a-z]_[A-Za-z0-9_-]{20,}", ""),
    ("JWT", r"\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}", ""),
    // By where the value is (`context`), after the rules above, so a value they know keeps its own kind.
    (
        "header",
        r#"(?im)(?P<keep>^[\t ]*(?:[-*][\t ]+)?(?:cookie|set-cookie|authorization|proxy-authorization|x-[a-z0-9-]*(?:token|key|secret|auth|session)[a-z0-9-]*)[\t ]*:[\t ]*)(?P<value>\S[^\r\n]*)"#,
        "",
    ),
    // `"cookie": "…"`.
    (
        "header",
        r#"(?i)(?P<keep>"(?:cookie|set-cookie|authorization|proxy-authorization|x-[a-z0-9-]*(?:token|key|secret|auth|session)[a-z0-9-]*)"\s*:\s*")(?P<value>(?:[^"\\]|\\.)+)"#,
        "",
    ),
    // The same inside JSON carried in a JSON string: `\"cookie\": \"…\"`.
    (
        "header",
        r#"(?i)(?P<keep>\\"(?:cookie|set-cookie|authorization|proxy-authorization|x-[a-z0-9-]*(?:token|key|secret|auth|session)[a-z0-9-]*)\\"\s*:\s*\\")(?P<value>(?:[^"\\]|\\\\.|\\[^"])+)"#,
        "",
    ),
    // HAR's and Playwright's `{"name": "cookie", "value": "…"}`.
    (
        "header",
        r#"(?i)(?P<keep>"name"\s*:\s*"(?:cookie|set-cookie|authorization|proxy-authorization|x-[a-z0-9-]*(?:token|key|secret|auth|session)[a-z0-9-]*)"\s*,\s*"value"\s*:\s*")(?P<value>(?:[^"\\]|\\.)+)"#,
        "",
    ),
    // A Playwright snapshot's field with a secret's name: `- textbox "Signing Secret" [ref=e7]: …`.
    (
        "labelled secret",
        r#"(?im)(?P<keep>^[\t ]*-[\t ]+(?:textbox|textarea|code|generic|text|paragraph)[\t ]+"(?P<label>[^"\r\n]*)"[^:"\r\n]*:[\t ]*)(?P<value>\S[^\r\n]*)"#,
        "",
    ),
];

/// Whether a rule goes by where a value is rather than its shape: it leaves a value the rules before it already
/// redacted as it is, and redacts a labelled one only when the label names a secret.
fn context(kind: &str) -> bool {
    matches!(kind, "header" | "labelled secret")
}

/// Words in a field's label that name a secret.
static SECRET_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)secret|token|api[ _-]?key|(?:access|secret|license|encryption|signing|private)[ _-]key|password|passphrase|credential")
        .expect("a valid pattern")
});
/// A label for something else about a secret: its name, ID or type ("Token name", "Key ID"), or a search or filter
/// ("Search tokens").
static NOT_SECRET_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:secret|token|key|password|credential)s?[ _-]+(?:name|id|type|scope|label|description|note|permission|prefix|hint)s?\b|\b(?:name|id|search|filter|description|note|scope|type|label|permission)s?:?\s*$|^\s*(?:search|filter|find)\b|\[REDACTED")
        .expect("a valid pattern")
});

/// Whether a field's label names a secret it holds.
fn names_secret(label: &str) -> bool {
    SECRET_LABEL.is_match(label) && !NOT_SECRET_LABEL.is_match(label)
}

/// A snapshot line that can label the field after it: a short text of its own (`- generic: Client Secret`,
/// `- heading "Signing Secret" [level=3]`). A sentence isn't a label.
static LABEL_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^[\t ]*-[\t ]+(?:generic|text|paragraph|label|strong|term|heading|cell)(?:[\t ]+"(?P<name>[^"]{1,60})")?(?:[\t ]+\[[^\]]*\])*[\t ]*(?::[\t ]*(?P<text>[^\r\n]{1,60}))?[\t ]*\r?$"#)
        .expect("a valid pattern")
});
/// A snapshot line holding a value in a field with no name of its own: `- textbox [ref=e12]: …`.
static VALUE_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?P<keep>[\t ]*-[\t ]+(?:textbox|textarea|code|generic|text)(?:[\t ]+\[[^\]\r\n]*\])*[\t ]*:[\t ]*)(?P<value>\S[^\r\n]*?)(?P<cr>\r?)$")
        .expect("a valid pattern")
});

/// A line with no text of its own (a container: `- generic [ref=e31]:`) or a link's `/url:`: a label stays across it.
static CARRIES_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\t ]*-[\t ]+(?:[a-z]+(?:[\t ]+\[[^\]\r\n]*\])*[\t ]*:?|/url:[^\r\n]*)[\t ]*\r?$")
        .expect("a valid pattern")
});

/// How far a snapshot line is indented.
fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

/// A short label: at most five words.
fn short_label(l: &str) -> Option<&str> {
    let l = l.trim().trim_end_matches(':').trim();
    (!l.is_empty() && l.split_whitespace().count() <= 5).then_some(l)
}

/// Each value in an unnamed field redacted when the label line before it names a secret, line by line: the label is
/// the nearest line before with a short text of its own, across containers (`- generic [ref=e31]:`) and links, and
/// only while the lines stay at least as indented as it.
fn redact_by_label_line(text: &str) -> Option<String> {
    if !text.contains('\n') || !SECRET_LABEL.is_match(text) {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut label: Option<(String, usize)> = None;
    let mut changed = false;
    for line in text.split_inclusive('\n') {
        let (body, end) = line.strip_suffix('\n').map_or((line, ""), |l| (l, "\n"));
        if label.as_ref().is_some_and(|(_, at)| indent(body) < *at) {
            label = None;
        }
        let mut written = false;
        if let Some((l, _)) = &label
            && names_secret(l)
            && let Some(c) = VALUE_LINE.captures(body)
            && !ALREADY.is_match(&c["value"])
        {
            out.push_str(&c["keep"]);
            out.push_str(&placeholder("labelled secret"));
            out.push_str(&c["cr"]);
            written = true;
            changed = true;
        }
        if !written {
            out.push_str(body);
        }
        out.push_str(end);
        if !CARRIES_LABEL.is_match(body) {
            label = LABEL_LINE.captures(body).and_then(|c| {
                c.name("text")
                    .or(c.name("name"))
                    .and_then(|m| short_label(m.as_str()))
                    .map(|l| (l.to_string(), indent(body)))
            });
        }
    }
    changed.then_some(out)
}

/// A value that is already a placeholder, perhaps after a scheme (`Bearer [REDACTED JWT]`).
static ALREADY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[A-Za-z]+ )?\[REDACTED [^\]]+\]\s*$").expect("a valid pattern"));

/// ASCII word boundaries, which keep the regex engine on its fast path for pages with other scripts. Every `\b` in the
/// patterns is a word boundary: none of them matches a literal backslash followed by `b`.
fn ascii(re: &str) -> String {
    re.replace(r"\b", r"(?-u:\b)")
}

static RULES: LazyLock<(RegexSet, Vec<Rule>)> = LazyLock::new(|| {
    let set = RegexSet::new(PATTERNS.iter().map(|(_, re, _)| ascii(re))).expect("valid patterns");
    let rules = PATTERNS
        .iter()
        .map(|(kind, re, after)| {
            let re = Regex::new(&ascii(re)).expect("a valid pattern");
            let keep = if re.capture_names().any(|n| n == Some("keep")) { "${keep}" } else { "" };
            Rule { kind, re, with: format!("{keep}{}{after}", placeholder(kind)) }
        })
        .collect();
    (set, rules)
});

/// A run of base64 (standard or URL-safe) characters, with its padding.
static RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9+/_-]{40,}={0,2}").expect("a valid pattern"));

/// What comes before a run that isn't a secret: an SSH public key's type, a key fingerprint, an integrity hash, a data
/// URI's bytes.
static NOT_SECRET_BEFORE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:(?:ssh-(?:rsa|ed25519|dss)|ecdsa-sha2-nistp[0-9]+|sk-(?:ssh-ed25519|ecdsa-sha2-nistp256)@openssh\.com) |SHA256:|sha(?:1|256|384|512)-|;base64,)$")
        .expect("a valid pattern")
});

/// The shortest random-looking run redacted.
const RUN_MIN: usize = 40;
/// At most one `/` in this many characters: random base64 has one in 64 on average, a path one in every word.
const SLASH_EVERY: usize = 12;
/// Bits of entropy per character a run needs, counted over its characters: random base64 of 40 characters measures
/// about 4.7 and has about six digits; words joined in camel case can reach 4.4 with a digit or two. So a run needs
/// [`RUN_ENTROPY`] and three digits, or [`RUN_ENTROPY_ALONE`]: random 40-character tokens fail both 0.6% of the time.
const RUN_ENTROPY: f64 = 4.3;
const RUN_ENTROPY_ALONE: f64 = 4.6;

/// The text with every credential-shaped part replaced, and the kinds found (each once, in the order of the rules).
pub fn redact(text: &str) -> (Cow<'_, str>, Vec<&'static str>) {
    let (set, rules) = &*RULES;
    let mut out = Cow::Borrowed(text);
    let mut kinds: Vec<&'static str> = vec![];
    // Only the rules that match the text as given; each runs on what the ones before it left.
    for i in set.matches(text).iter() {
        let r = &rules[i];
        if !r.re.is_match(&out) {
            continue;
        }
        let hit = if !context(r.kind) {
            out = Cow::Owned(r.re.replace_all(&out, r.with.as_str()).into_owned());
            true
        } else {
            let mut hit = false;
            let replaced = r.re.replace_all(&out, |c: &regex::Captures<'_>| {
                let whole = c.get(0).map_or("", |m| m.as_str());
                let value = c.name("value").map_or("", |m| m.as_str());
                let label = c.name("label").map(|m| m.as_str());
                let named = label.is_none_or(names_secret);
                if !named || ALREADY.is_match(value) {
                    return whole.to_string();
                }
                hit = true;
                let mut kept = String::new();
                c.expand("${keep}", &mut kept);
                format!("{kept}{}", placeholder(r.kind))
            });
            if hit {
                out = Cow::Owned(replaced.into_owned());
            }
            hit
        };
        if hit && !kinds.contains(&r.kind) {
            kinds.push(r.kind);
        }
    }
    if let Some(by_label) = redact_by_label_line(&out) {
        out = Cow::Owned(by_label);
        if !kinds.contains(&"labelled secret") {
            kinds.push("labelled secret");
        }
    }
    let mut found = false;
    let replaced = RUN.replace_all(&out, |c: &regex::Captures<'_>| {
        let m = c.get(0).expect("the whole match");
        let before = &out[..m.start()];
        let run = m.as_str();
        let hash = ["sha1-", "sha256-", "sha384-", "sha512-"].iter().any(|p| run.starts_with(p));
        if looks_random(run) && !hash && !in_path(before, run) && !NOT_SECRET_BEFORE.is_match(tail(before)) {
            found = true;
            placeholder(RANDOM)
        } else {
            m.as_str().to_string()
        }
    });
    if found {
        out = Cow::Owned(replaced.into_owned());
        kinds.push(RANDOM);
    }
    (out, kinds)
}

/// The last 40 bytes or so of a text, cut at a character boundary.
fn tail(s: &str) -> &str {
    let mut at = s.len().saturating_sub(40);
    while !s.is_char_boundary(at) {
        at += 1;
    }
    &s[at..]
}

/// Whether a run is a path: it starts with `/`, or it's in a link's path (the word it's in, back to the last space or
/// quote, has `://` before it and no `?`, `#` or `=` yet).
fn in_path(before: &str, run: &str) -> bool {
    let word =
        before.rsplit(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '(' | '<' | '[')).next().unwrap_or("");
    run.starts_with('/') && word.is_empty() || word.contains("://") && !word.contains(['?', '#', '='])
}

/// Whether a run reads as random: long enough, upper case, lower case and digits all in it, few `/`, and spread like
/// random text.
fn looks_random(run: &str) -> bool {
    let body = run.trim_end_matches('=');
    if body.len() < RUN_MIN || body.matches('/').count() * SLASH_EVERY > body.len() {
        return false;
    }
    let (upper, lower, digit) = body.bytes().fold((0, 0, 0), |(u, l, d), b| {
        (
            u + usize::from(b.is_ascii_uppercase()),
            l + usize::from(b.is_ascii_lowercase()),
            d + usize::from(b.is_ascii_digit()),
        )
    });
    let e = entropy(body);
    upper >= 2 && lower >= 2 && digit >= 1 && (digit >= 3 && e >= RUN_ENTROPY || e >= RUN_ENTROPY_ALONE)
}

/// Shannon entropy of the text's bytes, in bits per byte.
fn entropy(s: &str) -> f64 {
    let mut counts = [0u32; 256];
    for b in s.bytes() {
        counts[usize::from(b)] += 1;
    }
    let n = s.len() as f64;
    counts.iter().filter(|c| **c > 0).map(|c| f64::from(*c) / n).map(|p| -p * p.log2()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<&'static str> {
        redact(text).1
    }

    #[test]
    fn well_known_tokens_are_redacted_by_kind() {
        let slack = format!(
            "textbox \"Workspace token field\": xoxb-{}-{}-{}",
            "1234567890", "0987654321", "AbCdEfGhIjKlMnOpQrStUvWx"
        );
        let (out, k) = redact(&slack);
        assert_eq!(out, "textbox \"Workspace token field\": [REDACTED Slack token]");
        assert_eq!(k, vec!["Slack token"]);
        for (text, kind) in [
            (format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8"), "GitHub token"),
            (format!("github_pat_{}", "11ABCDEFG0123456789_abcdefghijklmnopqrstuvwxyzABCDEFGHIJ"), "GitHub token"),
            (format!("key AKIA{} here", "IOSFODNN7EXAMPLE"), "AWS access key"),
            (format!("sk-ant-api03-{}", "abcdefghijklmnopqrstuvwxyz0123456789"), "Anthropic key"),
            (format!("sk-proj-{}", "abcdefghijklmnopqrstuvwxyz0123"), "OpenAI key"),
            (format!("sk_live_{}", "4eC39HqLyjWDarjtT1zdp7dc"), "Stripe key"),
            (format!("AIza{}", "SyA-1234567890abcdefghijklmnopqrstu"), "Google API key"),
            (format!("fln_{}", "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"), "Fleetlayer token"),
            (format!("xapp-1-{}", "A0123456789-0123456789012-abcdef"), "Slack token"),
            (
                format!("https://hooks.slack.com/services/{}", "T00000000/B00000000/XXXXXXXXXXXXXXXXXXXXXXXX"),
                "Slack webhook",
            ),
        ] {
            let (out, k) = redact(&text);
            assert_eq!(k, vec![kind], "{text}");
            assert!(out.contains(&placeholder(kind)), "{out}");
        }
    }

    #[test]
    fn a_jwt_is_redacted_whole() {
        let jwt =
            ["eyJhbGciOiJIUzI1NiJ9", "eyJzdWIiOiIxMjM0NTY3ODkwIn0", "dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U"]
                .join(".");
        let text = format!("Authorization: Bearer {jwt}");
        let (out, k) = redact(&text);
        assert_eq!(out, "Authorization: Bearer [REDACTED JWT]");
        assert_eq!(k, vec!["JWT"]);
    }

    #[test]
    fn a_private_key_is_redacted_to_its_end_or_the_text_end() {
        let pem =
            ["BEGIN", "END"].map(|w| format!("-----{w} OPENSSH PRIVATE KEY-----")).join("\nb3BlbnNzaC1rZXktdjEAAAAA\n");
        assert_eq!(redact(&format!("a {pem} b")).0, "a [REDACTED private key] b");
        let cut = format!("x -----BEGIN {} PRIVATE KEY-----\nMIIEow", "RSA");
        assert_eq!(redact(&cut).0, "x [REDACTED private key]");
        // A public key isn't one.
        assert!(kinds("-----BEGIN PUBLIC KEY-----").is_empty());
    }

    #[test]
    fn long_random_strings_are_redacted_but_words_paths_and_hashes_are_not() {
        let secret = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY+9z3Qa1";
        let text = format!("secret: {secret}");
        let (out, k) = redact(&text);
        assert_eq!(out, "secret: [REDACTED long random string]");
        assert_eq!(k, vec!["long random string"]);
        // A prefixed token in a link still goes.
        let link = format!("https://example.com/cb?token=xoxp-{}", "1234567890-abcdefghijkl");
        assert_eq!(redact(&link).0, "https://example.com/cb?token=[REDACTED Slack token]");
        for ordinary in [
            // A commit hash and a SHA-256: no upper case.
            "da39a3ee5e6b4b0d3255bfef95601890afd80709",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            // Words.
            "ThisIsAVeryLongCamelCaseIdentifierNameForTesting12",
            "a-very-long-css-class-name-with-many-words-and-2-digits",
            // A document ID in a link's path.
            "https://docs.google.com/document/d/1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms/edit",
            // Paths.
            "/usr/local/share/Fleetlayer2/plugins/Browser9/node_modules/x",
            "see src/Fleetlayer2/plugins/Browser9/node_modules/x9/Ab",
        ] {
            assert!(kinds(ordinary).is_empty(), "{ordinary}");
        }
    }

    #[test]
    fn values_are_redacted_by_where_they_are_whatever_their_shape() {
        let headers = "Request headers:\n  cookie: sess=0a1b2c3d; theme=dark\n  Authorization: Bearer abc.def\n  accept: */*\n  x-api-key: 1234";
        let (out, k) = redact(headers);
        assert_eq!(
            out,
            "Request headers:\n  cookie: [REDACTED header]\n  Authorization: [REDACTED header]\n  accept: */*\n  x-api-key: [REDACTED header]"
        );
        assert_eq!(k, vec!["header"]);
        let json = r#"{"set-cookie": "sid=abc\"def; Path=/", "content-type": "text/html"}"#;
        assert_eq!(redact(json).0, r#"{"set-cookie": "[REDACTED header]", "content-type": "text/html"}"#);
        let snapshot = "- textbox \"Signing Secret\" [ref=e7]: 8f14e45fceea167a5a36dedd4bea2543\n- textbox \"App name\" [ref=e8]: Deploy bot";
        assert_eq!(
            redact(snapshot).0,
            "- textbox \"Signing Secret\" [ref=e7]: [REDACTED labelled secret]\n- textbox \"App name\" [ref=e8]: Deploy bot"
        );
        assert_eq!(
            redact("open https://deploy:hunter22@git.example.com/x").0,
            "open https://[REDACTED credentials in a link]@git.example.com/x"
        );
        // A field about a secret that doesn't hold one.
        let about = "- textbox \"Token name\" [ref=e2]: fleetlayer-ci\n- searchbox \"Search tokens\" [ref=e3]: deploy";
        assert!(kinds(about).is_empty(), "{about}");
        // The label on a line of its own, the value in an unnamed field after it.
        let sibling = "- generic [ref=e4]: Client Secret\n- textbox [ref=e5]: 8f14e45fceea167a5a36dedd4bea2543\n- generic: Client ID";
        assert_eq!(
            redact(sibling).0,
            "- generic [ref=e4]: Client Secret\n- textbox [ref=e5]: [REDACTED labelled secret]\n- generic: Client ID"
        );
        // Lines that pair up differently above the label don't hide it.
        let page = "- paragraph: These credentials allow your app to access the Slack API.\n- generic: App ID\n- generic: A0123\n- generic: Client ID\n- generic: 123.456\n- generic: Client Secret\n- textbox [ref=e12]: 8f14e45fceea167a5a36dedd4bea2543";
        let (out, k) = redact(page);
        assert!(out.ends_with("- generic: Client Secret\n- textbox [ref=e12]: [REDACTED labelled secret]"), "{out}");
        assert!(out.contains("- generic: 123.456") && out.contains("- generic: A0123"), "{out}");
        assert_eq!(k, vec!["labelled secret"]);
        // The label in one container, the value in another after it.
        let nested = "- generic [ref=e30]:\n  - generic: Client Secret\n  - generic [ref=e31]:\n    - textbox [ref=e32]: 8f14e45fceea167a5a36dedd4bea2543\n- generic [ref=e40]:\n  - textbox [ref=e41]: ordinary";
        assert_eq!(
            redact(nested).0,
            "- generic [ref=e30]:\n  - generic: Client Secret\n  - generic [ref=e31]:\n    - textbox [ref=e32]: [REDACTED labelled secret]\n- generic [ref=e40]:\n  - textbox [ref=e41]: ordinary"
        );
        // A sentence isn't a label, and words about a token don't stop one that is.
        assert!(
            kinds("- paragraph: Never share your signing secret with anyone.\n- generic [ref=e9]: Learn more")
                .is_empty()
        );
        let expiring = "- textbox \"Access token (expires in 2 hours)\" [ref=e1]: 8f14e45fceea167a5a36dedd4bea2543";
        assert_eq!(kinds(expiring), vec!["labelled secret"]);
        // Headers as name and value, and inside JSON carried in a string.
        let har = r#"[{"name": "Cookie", "value": "PHPSESSID=0a1b2c3d4e"}, {"name": "accept", "value": "*/*"}]"#;
        assert_eq!(
            redact(har).0,
            r#"[{"name": "Cookie", "value": "[REDACTED header]"}, {"name": "accept", "value": "*/*"}]"#
        );
        let twice = r#""{\"authorization\": \"Basic dXNlcjpwYXNz\"}""#;
        assert_eq!(redact(twice).0, r#""{\"authorization\": \"[REDACTED header]\"}""#);
        let slashed = r#""{\"cookie\": \"sid=ab\\/cd; x=1\", \"a\": 1}""#;
        assert_eq!(redact(slashed).0, r#""{\"cookie\": \"[REDACTED header]\", \"a\": 1}""#);
        // A token a rule knows keeps its own kind in a header or a labelled field.
        let bearer = format!("Authorization: Bearer ghp_{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
        assert_eq!(kinds(&bearer), vec!["GitHub token"]);
        // A field with a secret's label but no value, and a link with no password.
        assert!(kinds("- textbox \"API token\" [ref=e9]\n- link \"https://user@example.com\"").is_empty());
    }

    #[test]
    fn more_prefixed_tokens() {
        for (text, kind) in [
            (format!("shpat_{}", "0123456789abcdef0123456789abcdef"), "Shopify token"),
            (format!("dop_v1_{}", "0123456789abcdef".repeat(4)), "DigitalOcean token"),
            (format!("hf_{}", "AbCdEfGhIjKlMnOpQrStUvWxYz012345"), "Hugging Face token"),
            (
                format!("bot{}:AA{}", "1234567890", "HdqTcvCH1vGWJxfSeofSAs0K5PALDsaw").replace("bot", "bot "),
                "Telegram bot token",
            ),
            (format!("lin_api_{}", "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789"), "Linear key"),
        ] {
            assert_eq!(kinds(&text), vec![kind], "{text}");
        }
    }

    #[test]
    fn a_random_string_in_a_query_goes_but_keys_and_hashes_stay() {
        let link = "https://example.com/cb?code=Zx9Qw3Er7Ty1Ui5Op2As6Df0Gh4Jk8LzXcVbNm1Q2W3";
        assert_eq!(redact(link).0, "https://example.com/cb?code=[REDACTED long random string]");
        for ordinary in [
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGq9Rz3Xc8Yb7Ua6Tc5Sd4Re3Qf2Pg1Oh0Ni9Mj8Lk7 me@laptop",
            "SHA256:nThbg6kXUpJWGl7E1IGOCspRomTxdCARLviKw6E5SY8xYzQ",
            "integrity=\"sha512-Zx9Qw3Er7Ty1Ui5Op2As6Df0Gh4Jk8LzXcVbNm1Q2W3Ab\"",
            "<img src=\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk\">",
        ] {
            assert!(kinds(ordinary).is_empty(), "{ordinary}");
        }
    }

    #[test]
    fn a_page_with_other_scripts_is_redacted_too() {
        let text = format!("Jeton : xoxb-{}-{} — トークン", "1234567890", "AbCdEfGhIjKlMnOpQrStUvWx");
        assert_eq!(redact(&text).0, "Jeton : [REDACTED Slack token] — トークン");
    }

    #[test]
    fn ordinary_text_is_untouched_and_borrowed() {
        let text = "- button \"Add an OAuth scope\" [ref=e42]\n- Page URL: https://api.slack.com/apps/A01/oauth";
        assert!(matches!(redact(text).0, Cow::Borrowed(_)));
        assert!(kinds("sk-short and xoxb-short").is_empty());
    }
}
