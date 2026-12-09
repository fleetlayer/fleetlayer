//! Names in the dashboard's words (copy.toml's voice): a sentence's parts as HTML, a principal standing alone, a
//! session or a request's asker as a row's title.

use crate::model::Session;
use crate::views::{detail_block, esc};

/// Parts of a sentence (fleetlayer_protocol::plain) as HTML, styled the same on every surface: a name in sans, a
/// computer in grey, code in mono.
pub fn parts_html(parts: &[fleetlayer_protocol::plain::Part]) -> String {
    use fleetlayer_protocol::plain::Part;
    parts
        .iter()
        .map(|p| match p {
            Part::Text(t) => esc(t),
            Part::Name(n) => format!(r#"<span class="nm">{}</span>"#, esc(n)),
            Part::Machine(m) => format!(r#"<span class="mach">{}</span>"#, esc(m)),
            Part::Code(c) => format!("<code>{}</code>", esc(c)),
        })
        .collect()
}

/// A principal in plain words (`-@laptop` as "laptop", `plugin:x@laptop` as "the x plugin on laptop", `a@b` as "a on
/// b"), the raw form kept as its tooltip.
///
/// Standing on its own (a title, a meta line), a name's styling marks it, so the quotes plain text puts round a name an
/// agent chose are left off; inside a sentence ([`parts_html`] alone) they stay, the only marker there.
pub fn addr(a: &str) -> String {
    use fleetlayer_protocol::plain::Part;
    let bare = |s: &str| s.strip_prefix('\u{201C}').and_then(|s| s.strip_suffix('\u{201D}')).unwrap_or(s).to_string();
    let parts: Vec<Part> = fleetlayer_protocol::plain::principal_parts(a)
        .into_iter()
        .map(|p| match p {
            Part::Name(n) => Part::Name(bare(&n)),
            Part::Machine(m) => Part::Machine(bare(&m)),
            Part::Code(c) => Part::Code(bare(&c)),
            text => text,
        })
        .collect();
    if fleetlayer_protocol::plain::plain_text(&parts) == a {
        format!(r#"<span class="named">{}</span>"#, parts_html(&parts))
    } else {
        format!(r#"<span class="named" title="{}">{}</span>"#, esc(a), parts_html(&parts))
    }
}

/// A session standing alone (a row's title): its name, then "on" and the computer it's on, both in grey ("on" keeps it reading right when copied or spoken) (copy.toml's voice), its
/// address as the tooltip.
pub fn session_title(x: &Session) -> String {
    format!(
        r#"<span class="named" title="{}"><span class="nm">{}</span> <span class="on">on <span class="mach">{}</span></span></span>"#,
        esc(&x.address()),
        esc(&fleetlayer_protocol::plain::one_line(&x.name())),
        esc(&x.node),
    )
}

/// Who's asking, standing alone as a request's title: a session is its name with the computer in grey beside it, as
/// in every other row (copy.toml's voice); anyone else is named as [`addr`] names them.
pub(crate) fn asker_title(from: &str) -> String {
    match from.rsplit_once('@') {
        Some((tab, node)) if !tab.contains(':') && !matches!(tab, "-" | "*" | "") => format!(
            r#"<span class="named" title="{}"><span class="nm">{}</span> <span class="on">on <span class="mach">{}</span></span></span>"#,
            esc(from),
            esc(&fleetlayer_protocol::plain::one_line(tab)),
            esc(&fleetlayer_protocol::plain::one_line(node)),
        ),
        _ => addr(from),
    }
}

/// The line under a request's title: what it asks ("Wants to use laptop's browser", its terms on hover), then the
/// detail its asker gave, `one` making a one-line detail.
pub(crate) fn ask_sub(a: &crate::model::Approval, one: impl Fn(&str) -> String) -> String {
    let ask = format!(
        r#"<span title="{}">{}</span>"#,
        esc(&format!("{} {} {}", a.from, a.verb, a.to)),
        parts_html(&fleetlayer_protocol::plain::ask_predicate_parts(&a.verb, &a.to))
    );
    let detail = a.detail.as_deref().unwrap_or("");
    // A 1Password reveal on one line: which items, to run what, and why; its arguments only where it's opened.
    if let Some(r) = fleetlayer_protocol::plain::reveal(detail) {
        let items = r.items.iter().map(|i| esc(i)).collect::<Vec<_>>().join(", ");
        let run = r.command.map(|c| format!(" to run <code>{}</code>", esc(&c))).unwrap_or_default();
        let why = r.why.map(|w| format!(" · {}", one(&w))).unwrap_or_default();
        return format!(
            r#"<span title="{}">Wants {items} from 1Password{run}</span>{why}"#,
            esc(&format!("{} {} {}", a.from, a.verb, a.to))
        );
    }
    if detail.trim().is_empty() {
        ask
    } else if detail.trim_end().contains('\n') {
        format!("<p>{ask}</p>{}", detail_block(detail))
    } else {
        format!("{ask} · {}", one(detail))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reveal's line in a list says what it wants in plain words, never its raw arguments.
    #[test]
    fn a_reveal_in_a_list_is_one_plain_line() {
        let a = crate::model::Approval {
            from: "infra-plan@build".into(),
            verb: "use_tool".into(),
            to: "tool:1password@build".into(),
            detail: Some(
                r#"reveal {"refs": ["op://infra/tf/credential"], "set": "5c6f", "why": "plan it", "command": ["bash", "/x/plan.sh"]}"#
                    .into(),
            ),
            ..Default::default()
        };
        let line = ask_sub(&a, esc);
        assert!(
            line.contains("Wants infra / tf / credential from 1Password to run <code>bash plan.sh</code>"),
            "{line}"
        );
        assert!(line.ends_with(" · plan it") && !line.contains("5c6f") && !line.contains("op://"), "{line}");
    }

    #[test]
    fn a_name_standing_alone_is_marked_by_its_style_not_quotes() {
        let a = addr("copy deck@agents");
        assert!(a.contains(r#"<span class="nm">copy deck</span> on <span class="mach">agents</span>"#), "{a}");
        assert!(!a.contains('\u{201C}'), "{a}");
        // In a sentence the quotes stay, the only marker there.
        let s = parts_html(&fleetlayer_protocol::plain::ask_predicate_parts("start", "copy deck@agents"));
        assert!(s.contains('\u{201C}'), "{s}");
    }
}
