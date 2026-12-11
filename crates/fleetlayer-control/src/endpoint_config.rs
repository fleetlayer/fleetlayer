//! An endpoint's own settings, set with a command and stored with it, so a new sender needs no code: which reader reads
//! its deliveries, filters that keep only the deliveries that match, and templates for the subject, summary and repeat
//! key of each event, or an agent-written parser on a node in place of all that. Filters and templates read the
//! delivery's JSON body as the sender sent it, except Alertmanager's, which they read one alert at a time (an alert as
//! its event's body has it: `labels.severity`, `annotations.summary`, `status`, `receiver`).
//!
//! - A filter is `<path>=<value>[|<value>…]` or `<path>!=<value>[|<value>…]`; every filter must match. A path is
//!   dot-separated keys and array indexes (`pipeline.vcs.branch`, `alerts.0.status`); a missing value is empty.
//! - A template is text with `{<path>}` placeholders, filled from the body, and `{$date}` (today, UTC). A value that
//!   isn't text is filled in as JSON; a missing one is empty. A filled subject or repeat key is cut to 200
//!   characters, a summary to 1000.

use fleetlayer_protocol::ext::Event;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::readers::Reader;

/// The most filters an endpoint keeps, and the longest template.
const MAX_FILTERS: usize = 20;
const MAX_TEMPLATE: usize = 500;
/// The longest a filled subject or repeat key, and summary, may be.
const MAX_FILLED: usize = 200;
const MAX_FILLED_SUMMARY: usize = 1000;

/// Where an endpoint's parser runs: the node that holds it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParserRef {
    pub node: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EndpointConfig {
    /// The reader; None reads each delivery by its headers and shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader: Option<Reader>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat_key: Option<String>,
    /// An agent-written parser reads each delivery in place of the reader and templates (`docs/protocol.md`,
    /// "Webhook parsers"); the filters still apply first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parser: Option<ParserRef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Filter {
    path: String,
    negate: bool,
    values: Vec<String>,
}

fn parse_filter(f: &str) -> anyhow::Result<Filter> {
    let (path, negate, values) = if let Some((p, v)) = f.split_once("!=") {
        (p, true, v)
    } else if let Some((p, v)) = f.split_once('=') {
        (p, false, v)
    } else {
        anyhow::bail!("filter {f:?} isn't <path>=<value> or <path>!=<value>");
    };
    let path = path.trim();
    anyhow::ensure!(valid_path(path), "filter {f:?}: {path:?} isn't a path like workflow.status");
    Ok(Filter { path: path.into(), negate, values: values.split('|').map(|v| v.trim().to_string()).collect() })
}

fn valid_path(p: &str) -> bool {
    !p.is_empty()
        && p.split('.').all(|k| !k.is_empty())
        && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '$'))
}

impl EndpointConfig {
    /// Check every filter and template, so a bad one is refused when it's set rather than ignored later, and refuse
    /// settings that would refuse every delivery: an endpoint with a signing secret (`signed`) pinned to a reader
    /// whose sender doesn't sign.
    pub fn validate_for(&self, signed: bool) -> anyhow::Result<()> {
        // Checked with a parser too: the parser can be taken off later, and the reader would refuse everything then.
        if signed
            && let Some(r) = self.reader
            && !Reader::signs(r)
        {
            anyhow::bail!(
                "the endpoint has a signing secret, and {} deliveries are never signed, so every one would be refused: \
                 clear the secret first (fleetlayer admin endpoint secret <endpoint> --clear), or pick another reader",
                r.name()
            );
        }
        self.validate()
    }

    /// Check every filter and template, so a bad one is refused when it's set rather than ignored later.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(self.filters.len() <= MAX_FILTERS, "at most {MAX_FILTERS} filters");
        for f in &self.filters {
            parse_filter(f)?;
        }
        for (name, t) in [("subject", &self.subject), ("summary", &self.summary), ("repeat key", &self.repeat_key)] {
            if let Some(t) = t {
                anyhow::ensure!(!t.trim().is_empty(), "the {name} template is empty");
                anyhow::ensure!(t.len() <= MAX_TEMPLATE, "the {name} template is longer than {MAX_TEMPLATE} bytes");
                for p in placeholders(t) {
                    anyhow::ensure!(p == "$date" || valid_path(p), "the {name} template's {{{p}}} isn't a path");
                }
            }
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        *self == EndpointConfig::default()
    }

    /// Whether a delivery passes every filter. A body that isn't JSON passes only when there are none.
    pub fn keeps(&self, body: Option<&Value>) -> bool {
        self.filters.iter().all(|f| {
            let Ok(f) = parse_filter(f) else { return false };
            let got = body.map(|b| text_at(b, &f.path)).unwrap_or_default();
            f.values.contains(&got) != f.negate
        })
    }

    /// Apply the templates to an event read from `body`. A subject or summary that fills to nothing keeps the
    /// reader's, and so does a repeat key with a path the body doesn't have (or it would match every such delivery).
    /// The repeat key is the endpoint's (`<endpoint id>:<key>`), so two endpoints on one channel never take each
    /// other's for a repeat.
    pub fn apply(&self, endpoint_id: &str, body: Option<&Value>, e: &mut Event) {
        let null = Value::Null;
        let b = body.unwrap_or(&null);
        if let Some(t) = &self.subject {
            let (s, _) = fill(t, b);
            if !s.is_empty() {
                e.subject = Some(cut(&s, MAX_FILLED));
            }
        }
        if let Some(t) = &self.summary {
            let (s, _) = fill(t, b);
            if !s.is_empty() {
                e.summary = cut(&s, MAX_FILLED_SUMMARY);
            }
        }
        if let Some(t) = &self.repeat_key {
            let (k, missing) = fill(t, b);
            if !missing && !k.is_empty() {
                e.dedupe_key = Some(format!("{endpoint_id}:{}", cut(&k, MAX_FILLED)));
            }
        }
    }

    /// The settings as command-line flags, for showing them.
    pub fn describe(&self) -> Vec<String> {
        let mut out = vec![];
        if let Some(r) = self.reader {
            out.push(format!("reader: {}", r.name()));
        }
        for f in &self.filters {
            out.push(format!("filter: {f}"));
        }
        for (k, v) in [("subject", &self.subject), ("summary", &self.summary), ("repeat key", &self.repeat_key)] {
            if let Some(v) = v {
                out.push(format!("{k}: {v}"));
            }
        }
        if let Some(p) = &self.parser {
            out.push(format!("parser: on {}", p.node));
        }
        out
    }
}

/// A change to an endpoint's settings: what's given replaces what's there; `clear` starts from nothing.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigChange {
    #[serde(default)]
    pub clear: bool,
    /// `auto` unpins the reader.
    #[serde(default)]
    pub reader: Option<String>,
    /// Replace the filters (an empty list removes them).
    #[serde(default)]
    pub filters: Option<Vec<String>>,
    /// An empty template removes it.
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub repeat_key: Option<String>,
    /// The node that holds the endpoint's parser; `""` removes it.
    #[serde(default)]
    pub parser: Option<String>,
}

impl ConfigChange {
    /// The settings after this change, checked as [`EndpointConfig::validate`] does.
    #[cfg(test)]
    pub fn apply_to(&self, cur: &EndpointConfig) -> anyhow::Result<EndpointConfig> {
        self.apply_to_endpoint(cur, false)
    }

    /// The settings after this change to an endpoint, `signed` when it has a signing secret.
    pub fn apply_to_endpoint(&self, cur: &EndpointConfig, signed: bool) -> anyhow::Result<EndpointConfig> {
        let mut c = if self.clear { EndpointConfig::default() } else { cur.clone() };
        if let Some(r) = &self.reader {
            c.reader = match r.as_str() {
                "auto" => None,
                r => Some(Reader::parse(r).ok_or_else(|| {
                    anyhow::anyhow!("no reader called {r} (readers: auto, {})", Reader::NAMES.join(", "))
                })?),
            };
        }
        if let Some(f) = &self.filters {
            c.filters = f.clone();
        }
        let set = |t: &Option<String>, cur: &mut Option<String>| {
            if let Some(t) = t {
                *cur = (!t.is_empty()).then(|| t.clone());
            }
        };
        set(&self.subject, &mut c.subject);
        set(&self.summary, &mut c.summary);
        set(&self.repeat_key, &mut c.repeat_key);
        if let Some(n) = &self.parser {
            anyhow::ensure!(
                n.is_empty() || n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')),
                "{n:?} isn't a node name"
            );
            c.parser = (!n.is_empty()).then(|| ParserRef { node: n.clone() });
        }
        c.validate_for(signed)?;
        Ok(c)
    }
}

/// The value at a dot path, as text: strings as they are, other values as JSON, missing as empty.
fn text_at(v: &Value, path: &str) -> String {
    let mut cur = v;
    for k in path.split('.') {
        let next = match cur {
            Value::Object(o) => o.get(k),
            Value::Array(a) => k.parse::<usize>().ok().and_then(|i| a.get(i)),
            _ => None,
        };
        match next {
            Some(n) => cur = n,
            None => return String::new(),
        }
    }
    match cur {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The `{…}` placeholders in a template.
fn placeholders(t: &str) -> Vec<&str> {
    let mut out = vec![];
    let mut rest = t;
    while let Some(start) = rest.find('{') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else { break };
        out.push(&after[..end]);
        rest = &after[end + 1..];
    }
    out
}

/// At most `max` characters, `…` marking a cut.
fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { format!("{}…", s.chars().take(max - 1).collect::<String>()) }
}

/// Whether `path` names a value in `v` (null counts as missing).
fn present(v: &Value, path: &str) -> bool {
    let mut cur = v;
    for k in path.split('.') {
        let next = match cur {
            Value::Object(o) => o.get(k),
            Value::Array(a) => k.parse::<usize>().ok().and_then(|i| a.get(i)),
            _ => None,
        };
        match next {
            Some(n) => cur = n,
            None => return false,
        }
    }
    !cur.is_null()
}

/// A template filled from `body`, on one line, and whether any path it names is missing.
fn fill(t: &str, body: &Value) -> (String, bool) {
    let mut missing = false;
    let mut out = String::new();
    let mut rest = t;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return (one_line(&out), missing);
        };
        let p = &after[..end];
        if p == "$date" {
            out.push_str(&jiff::Timestamp::now().strftime("%Y-%m-%d").to_string());
        } else {
            missing |= !present(body, p);
            out.push_str(&text_at(body, p));
        }
        // A filled template can't grow without end: a placeholder can name a whole object.
        if out.len() > 4 * MAX_FILLED_SUMMARY {
            break;
        }
        rest = &after[end + 1..];
    }
    if out.len() <= 4 * MAX_FILLED_SUMMARY {
        out.push_str(rest);
    }
    (one_line(&out), missing)
}

/// One line, as a summary or subject must be.
fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn event() -> Event {
        Event {
            channel: "ci".into(),
            kind: "webhook".into(),
            subject: Some("from the reader".into()),
            at: jiff::Timestamp::now(),
            dedupe_key: None,
            summary: "the reader's summary".into(),
            body: Value::Null,
        }
    }

    fn change(f: &[&str]) -> ConfigChange {
        ConfigChange { filters: Some(f.iter().map(|s| s.to_string()).collect()), ..Default::default() }
    }

    #[test]
    fn filters_keep_only_matching_deliveries() {
        let c = change(&["workflow.status=failed|error", "pipeline.vcs.branch=main"])
            .apply_to(&EndpointConfig::default())
            .unwrap();
        let body = |status: &str, branch: &str| json!({"workflow": {"status": status}, "pipeline": {"vcs": {"branch": branch}}});
        assert!(c.keeps(Some(&body("failed", "main"))));
        assert!(c.keeps(Some(&body("error", "main"))));
        assert!(!c.keeps(Some(&body("success", "main"))));
        assert!(!c.keeps(Some(&body("failed", "feature"))));
        assert!(!c.keeps(None), "a body that isn't JSON doesn't pass a filter");
        assert!(EndpointConfig::default().keeps(None));

        let c = change(&["level!=info|debug", "alerts.0.labels.severity=critical", "count=3"])
            .apply_to(&EndpointConfig::default())
            .unwrap();
        let b = json!({"level": "error", "count": 3, "alerts": [{"labels": {"severity": "critical"}}]});
        assert!(c.keeps(Some(&b)), "arrays by index, numbers as their text");
        assert!(
            !c.keeps(Some(&json!({"level": "info", "count": 3, "alerts": [{"labels": {"severity": "critical"}}]})))
        );
        let missing = change(&["level!=info"]).apply_to(&EndpointConfig::default()).unwrap();
        assert!(missing.keeps(Some(&json!({}))), "a missing value is empty, which isn't info");
    }

    #[test]
    fn templates_fill_the_subject_summary_and_repeat_key() {
        let ch = ConfigChange {
            subject: Some("{project.slug}@{pipeline.vcs.branch}".into()),
            summary: Some("{workflow.name} {workflow.status} on {pipeline.vcs.branch}\n(#{pipeline.number})".into()),
            repeat_key: Some("{workflow.id}".into()),
            ..Default::default()
        };
        let c = ch.apply_to(&EndpointConfig::default()).unwrap();
        let b = json!({"project": {"slug": "gh/o/r"}, "pipeline": {"number": 130, "vcs": {"branch": "main"}},
            "workflow": {"id": "w1", "name": "nightly", "status": "failed"}});
        let mut e = event();
        c.apply("ep1", Some(&b), &mut e);
        assert_eq!(e.subject.as_deref(), Some("gh/o/r@main"));
        assert_eq!(e.summary, "nightly failed on main (#130)");
        assert_eq!(e.dedupe_key.as_deref(), Some("ep1:w1"));

        // A template that fills to nothing leaves the reader's subject and summary.
        let c = ConfigChange { subject: Some("{nope}".into()), summary: Some("{nope}".into()), ..Default::default() }
            .apply_to(&EndpointConfig::default())
            .unwrap();
        let mut e = event();
        c.apply("ep1", Some(&b), &mut e);
        assert_eq!((e.subject.as_deref(), e.summary.as_str()), (Some("from the reader"), "the reader's summary"));

        let c = ConfigChange { repeat_key: Some("{project.slug}:{$date}".into()), ..Default::default() }
            .apply_to(&EndpointConfig::default())
            .unwrap();
        let mut e = event();
        c.apply("ep1", Some(&b), &mut e);
        assert!(e.dedupe_key.unwrap().starts_with("ep1:gh/o/r:20"));

        // A repeat key with a path the delivery lacks keeps the reader's: "ep1:" would match every such delivery.
        let c = ConfigChange { repeat_key: Some("{workflow.id}".into()), ..Default::default() }
            .apply_to(&EndpointConfig::default())
            .unwrap();
        let mut e = Event { dedupe_key: Some("circleci:d1".into()), ..event() };
        c.apply("ep1", Some(&json!({"type": "ping"})), &mut e);
        assert_eq!(e.dedupe_key.as_deref(), Some("circleci:d1"));

        // A placeholder naming a whole object is cut.
        let big = json!({"data": (0..5000).map(|i| format!("item {i}")).collect::<Vec<_>>()});
        let c = ConfigChange { summary: Some("{data}".into()), subject: Some("{data}".into()), ..Default::default() }
            .apply_to(&EndpointConfig::default())
            .unwrap();
        let mut e = event();
        c.apply("ep1", Some(&big), &mut e);
        assert_eq!(e.summary.chars().count(), 1000);
        assert_eq!(e.subject.unwrap().chars().count(), 200);
    }

    #[test]
    fn changes_replace_clear_and_refuse_what_wont_work() {
        let c = ConfigChange { reader: Some("circleci".into()), ..change(&["a=1"]) }
            .apply_to(&EndpointConfig::default())
            .unwrap();
        assert_eq!(c.reader, Some(Reader::Circleci));
        let c2 = ConfigChange { summary: Some("{x}".into()), ..Default::default() }.apply_to(&c).unwrap();
        assert_eq!((c2.reader, c2.filters.len(), c2.summary.as_deref()), (Some(Reader::Circleci), 1, Some("{x}")));
        let c3 = ConfigChange { reader: Some("auto".into()), summary: Some(String::new()), ..change(&[]) }
            .apply_to(&c2)
            .unwrap();
        assert!(c3.is_empty(), "{c3:?}");
        let c4 = ConfigChange { clear: true, ..Default::default() }.apply_to(&c2).unwrap();
        assert!(c4.is_empty());

        assert!(ConfigChange { reader: Some("jenkins".into()), ..Default::default() }.apply_to(&c).is_err());
        assert!(change(&["no operator"]).apply_to(&c).is_err());
        assert!(change(&["bad path!=x"]).apply_to(&c).is_err());
        assert!(ConfigChange { subject: Some("{a b}".into()), ..Default::default() }.apply_to(&c).is_err());
        assert!(change(&["a=1"; 21]).apply_to(&c).is_err());
        assert_eq!(c.describe(), ["reader: circleci", "filter: a=1"]);

        // A signed endpoint can't be pinned to a reader whose sender never signs (Alertmanager): every delivery would be
        // refused. Generic senders may sign with Standard Webhooks.
        let pin = |r: &str| ConfigChange { reader: Some(r.into()), ..Default::default() };
        assert!(pin("generic").apply_to_endpoint(&EndpointConfig::default(), true).is_ok(), "Standard Webhooks");
        assert!(pin("alertmanager").apply_to_endpoint(&EndpointConfig::default(), true).is_err());
        assert!(pin("sentry").apply_to_endpoint(&EndpointConfig::default(), true).is_ok());
        assert!(pin("generic").apply_to_endpoint(&EndpointConfig::default(), false).is_ok());

        let p = ConfigChange { parser: Some("infra".into()), ..Default::default() }.apply_to(&c).unwrap();
        assert_eq!(p.parser, Some(ParserRef { node: "infra".into() }));
        assert_eq!(p.describe().last().unwrap(), "parser: on infra");
        assert!(
            ConfigChange { parser: Some(String::new()), ..Default::default() }.apply_to(&p).unwrap().parser.is_none()
        );
        assert!(ConfigChange { parser: Some("a/b".into()), ..Default::default() }.apply_to(&c).is_err());
    }
}
