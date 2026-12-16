//! The status line on Overview and Sessions while sessions are stopped at their usage limit (sc-12808): "Claude usage
//! is back at 12:00, in 9 hours. 17 sessions are waiting for it." Claude Code's own menu offers to wait until its
//! account resets, but it knows only that account; the node moves each session to the first account with room and it
//! carries on, so there's nothing for the person to do. Each menu used to be a Needs you item of its own; now none is,
//! and this line says when usage is back. The time is the control plane's (`roomAt` in `GET /v1/usage/trend`): the
//! soonest any account the hub holds has room by the rotator's own marks. The page's script shows it in the viewer's
//! time zone (`time[data-clock]`).

use std::collections::BTreeMap;

use serde_json::Value;

use crate::model::Snapshot;
use crate::views::esc;

/// The harnesses with sessions stopped at their usage limit, and how many each.
pub fn limited(s: &Snapshot) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for x in s.live_sessions().filter(|x| x.status() == "limited") {
        *out.entry(x.meta.harness.clone().unwrap_or_else(|| "claude".into())).or_insert(0) += 1;
    }
    out
}

/// "Claude", "Codex": a harness as the line names it.
pub(crate) fn title_of(harness: &str) -> String {
    let mut c = harness.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// "in 40 minutes", "in 9 hours", "in 2 days".
pub(crate) fn in_words(at: i64, now: i64) -> String {
    let m = ((at - now).max(0) + 30_000) / 60_000;
    let (n, unit) = match m {
        0..=59 => (m.max(1), "minute"),
        60..=2159 => ((m + 30) / 60, "hour"),
        _ => ((m + 720) / 1440, "day"),
    };
    format!("in {n} {unit}{}", if n == 1 { "" } else { "s" })
}

/// "12:00" in UTC, for a reader whose script doesn't run; the script puts the viewer's own clock in.
pub(crate) fn clock(at: i64) -> String {
    jiff::Timestamp::from_millisecond(at).map(|t| t.strftime("%H:%M UTC").to_string()).unwrap_or_default()
}

/// The line, or nothing when no session is stopped at its usage limit. `sessions` is where the count links: the
/// Sessions page grouped by state, where they're listed together.
pub fn line(s: &Snapshot, now: i64, sessions: &str) -> String {
    let mut o = String::new();
    for (harness, n) in limited(s) {
        let waiting = if n == 1 { "1&nbsp;session".to_string() } else { format!("{n}&nbsp;sessions") };
        let link = format!(r#"<a href="{}">{waiting}</a>"#, esc(sessions));
        let fleet: Option<&Value> = s.usage_trend.as_ref().map(|t| &t["fleets"][&harness]);
        let room = fleet.and_then(|f| f["roomAt"].as_str()).and_then(|t| t.parse::<jiff::Timestamp>().ok());
        // The node names its harness: this is HTML.
        let name = esc(&title_of(&harness));
        let is = if n == 1 { "is" } else { "are" };
        let words = match room.map(|t| t.as_millisecond()) {
            // An account has room: the node moves them within minutes.
            Some(at) if at <= now + 60_000 => {
                format!("<strong>{name} usage is back.</strong> {link} {is} moving to it and carrying on.")
            }
            Some(at) => {
                let iso = jiff::Timestamp::from_millisecond(at).map(|t| t.to_string()).unwrap_or_default();
                format!(
                    r#"<strong>{name} usage is back at <time datetime="{}" data-clock>{}</time>, {}.</strong> {link} {is} waiting for it."#,
                    esc(&iso),
                    esc(&clock(at)),
                    in_words(at, now)
                )
            }
            // No account the hub holds says when (or the trend couldn't be read).
            None => format!("{link} {is} waiting for {name} usage."),
        };
        o.push_str(&format!(
            r#"<p class="usage-wait" role="status">{}<span>{words}</span></p>"#,
            crate::icons::icon("gauge")
        ));
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_time_in_words_rounds_to_what_matters() {
        let now = 1_765_000_000_000;
        assert_eq!(in_words(now + 40 * 60_000, now), "in 40 minutes");
        assert_eq!(in_words(now + 20_000, now), "in 1 minute");
        assert_eq!(in_words(now + 9 * 3_600_000 + 10 * 60_000, now), "in 9 hours");
        assert_eq!(in_words(now + 61 * 60_000, now), "in 1 hour");
        assert_eq!(in_words(now + 50 * 3_600_000, now), "in 2 days");
        assert_eq!(clock(1_765_800_000_000), "12:00 UTC");
    }

    #[test]
    fn a_harness_name_is_escaped() {
        let prompt = json!({"source": "screen", "kind": "question", "id": "screen-limit-1"});
        let meta = json!({"tab": "api", "status": "idle", "prompt": prompt, "harness": "<b>x"});
        let s = Snapshot {
            sessions: vec![serde_json::from_value(json!({"sessionId": "s1", "node": "laptop", "meta": meta})).unwrap()],
            ..Default::default()
        };
        let o = line(&s, 1_765_000_000_000, "/sessions");
        assert!(o.contains("&lt;b&gt;x usage"), "{o}");
        assert!(!o.contains("<b>"), "{o}");
    }
}
