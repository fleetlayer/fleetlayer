//! The sidebar's seven pages and the tabs inside them (sc-11572, Nathan, 9 Dec 2026: "fewer top-level nav items, with
//! internal tabs to switch between various pages"). Each tab keeps its own address, so links and bookmarks still land.
//! A page with tabs shows its section's name as the heading and the tab bar under it; the tab's own page drops its
//! heading, since the selected tab already says it.

use std::fmt::Write as _;

use super::Page;
use crate::views::esc;

/// One tab: the page it shows, the key that tells tabs of one page apart (`""` for the page itself), its label and
/// its address.
pub(super) struct Tab {
    pub page: Page,
    pub key: &'static str,
    pub label: &'static str,
    pub href: &'static str,
}

/// One sidebar entry: its label and icon, and its tabs (the first is where the entry leads).
pub(super) struct Section {
    pub label: &'static str,
    pub icon: &'static str,
    pub tabs: &'static [Tab],
}

const fn tab(page: Page, label: &'static str, href: &'static str) -> Tab {
    Tab { page, key: "", label, href }
}

pub(super) static SECTIONS: &[Section] = &[
    Section { label: "Overview", icon: "layout-dashboard", tabs: &[tab(Page::Overview, "Overview", "/")] },
    Section { label: "Needs you", icon: "inbox", tabs: &[tab(Page::Todo, "Needs you", "/needs-you")] },
    Section {
        label: "Sessions",
        icon: "list-details",
        tabs: &[
            tab(Page::Sessions, "Sessions", "/sessions"),
            Tab { page: Page::Sessions, key: "models", label: "Models", href: "/sessions?tab=models" },
            tab(Page::Managers, "Managers", "/managers"),
        ],
    },
    Section { label: "Events", icon: "webhook", tabs: &[tab(Page::Events, "Events", "/events")] },
    // What the fleet is made of (Nathan, 9 Dec 2026: "Machines" held an odd mix). Six tabs at most: if Fleet grows,
    // Sync folds into Machines (it's per machine) before a seventh comes.
    Section {
        label: "Fleet",
        icon: "server",
        tabs: &[
            tab(Page::Machines, "Machines", "/machines"),
            tab(Page::Capacity, "Capacity", "/capacity"),
            tab(Page::Services, "Services", "/services"),
            tab(Page::Sync, "Sync", "/sync"),
            tab(Page::Architecture, "Architecture", "/architecture"),
            // The raw numbers every node publishes: here, not under Usage, which waits for a second account
            // (sc-11020), and Readings mustn't wait too.
            tab(Page::Readings, "Readings", "/readings"),
        ],
    },
    Section { label: "Usage", icon: "chart-bar", tabs: &[tab(Page::Usage, "Usage", "/usage")] },
    Section {
        label: "People",
        icon: "users",
        tabs: &[
            tab(Page::People, "People", "/people"),
            tab(Page::Teams, "Teams", "/teams"),
            tab(Page::Guests, "Guests", "/guests"),
            tab(Page::Outside, "Outside agents", "/outside-agents"),
            tab(Page::Rules, "Rules", "/rules"),
            tab(Page::Access, "Access", "/access"),
        ],
    },
];

/// The tab a page shows under. Leases is part of Capacity without being a tab (craftsman, 9 Dec 2026): it opens from
/// Capacity's "Waiting for room", under the Capacity tab, at its own address.
fn tab_page(page: Page) -> Page {
    match page {
        Page::Leases => Page::Capacity,
        p => p,
    }
}

/// The section a page belongs to.
pub(super) fn of(page: Page) -> &'static Section {
    let page = tab_page(page);
    SECTIONS.iter().find(|s| s.tabs.iter().any(|t| t.page == page)).unwrap_or(&SECTIONS[0])
}

/// A page's main with its section's heading and tab bar on top, when the section has tabs; `key` is the tab's key
/// (`models` for the Sessions page's Models tab). The page's own `<h1>` goes: the selected tab names it.
pub(super) fn wrap(page: Page, key: &str, main: String) -> String {
    let s = of(page);
    if s.tabs.len() < 2 {
        return main;
    }
    let mut o = format!(
        r#"<div class="section-head"><h1>{}</h1><nav class="tabbar" aria-label="{}">"#,
        esc(s.label),
        esc(s.label)
    );
    for t in s.tabs {
        let on = t.page == tab_page(page) && t.key == key;
        let _ = write!(
            o,
            r#"<a href="{}"{}>{}</a>"#,
            esc(t.href),
            if on { r#" aria-current="page""# } else { "" },
            esc(t.label)
        );
    }
    o.push_str("</nav></div>");
    if tab_page(page) == page {
        o.push_str(&without_h1(main));
    } else {
        // A page inside a tab keeps its own name, one level down, under a way back to the tab, so it reads as a page
        // you went into (craftsman, 9 Dec: not every lease is room on a machine).
        let back = s.tabs.iter().find(|t| t.page == tab_page(page)).expect("the tab it's in");
        let _ = write!(
            o,
            r#"<a class="page-back" href="{}">{}{}</a>"#,
            esc(back.href),
            crate::icons::icon("chevron-right"),
            esc(back.label)
        );
        o.push_str(&main.replacen("<h1>", "<h2>", 1).replacen("</h1>", "</h2>", 1));
    }
    o
}

/// The page without its first heading (and the heading's wrapper when that leaves it empty).
fn without_h1(main: String) -> String {
    let (Some(a), Some(b)) = (main.find("<h1>"), main.find("</h1>")) else { return main };
    if b < a {
        return main;
    }
    let mut m = main;
    m.replace_range(a..b + "</h1>".len(), "");
    m.replace(r#"<div class="page-head"></div>"#, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seven_entries_and_every_page_in_one() {
        assert_eq!(SECTIONS.len(), 7);
        assert!(SECTIONS.iter().all(|s| s.tabs.len() <= 6), "six tabs at most");
        for (p, _, _) in super::super::NAV {
            let n = SECTIONS.iter().filter(|s| s.tabs.iter().any(|t| t.page == tab_page(*p))).count();
            assert_eq!(n, 1, "{}", super::super::NAV.iter().find(|(x, _, _)| x == p).unwrap().1);
        }
    }

    #[test]
    fn a_tabbed_page_gets_its_sections_heading_and_tabs_and_loses_its_own() {
        let main = r#"<div class="page-head"><h1>Capacity</h1><p class="summary">x</p></div><p>body</p>"#.to_string();
        let o = wrap(Page::Capacity, "", main);
        assert!(
            o.starts_with(r#"<div class="section-head"><h1>Fleet</h1><nav class="tabbar" aria-label="Fleet">"#),
            "{o}"
        );
        assert!(o.contains(r#"<a href="/capacity" aria-current="page">Capacity</a>"#), "{o}");
        assert_eq!(o.matches("aria-current").count(), 1, "{o}");
        assert_eq!(o.matches("<h1>").count(), 1, "{o}");
        assert!(o.contains(r#"<div class="page-head"><p class="summary">x</p></div><p>body</p>"#), "{o}");
    }

    #[test]
    fn leases_opens_under_the_capacity_tab_with_its_own_name() {
        let main = r#"<div class="page-head"><h1>Leases</h1></div><p>body</p>"#.to_string();
        let o = wrap(Page::Leases, "", main);
        assert!(o.starts_with(r#"<div class="section-head"><h1>Fleet</h1>"#), "{o}");
        assert!(o.contains(r#"<a href="/capacity" aria-current="page">Capacity</a>"#), "{o}");
        assert!(!o.contains(r#"href="/leases""#), "not a tab: {o}");
        assert!(o.contains(r#"<div class="page-head"><h2>Leases</h2></div>"#), "{o}");
        assert!(o.contains(r#"<a class="page-back" href="/capacity">"#), "a way back to Capacity: {o}");
        assert!(o.find("page-back") < o.find("<h2>Leases"), "above the heading: {o}");
    }

    #[test]
    fn models_is_its_own_tab_and_untabbed_pages_are_untouched() {
        let o = wrap(Page::Sessions, "models", "<h1>Sessions</h1>".into());
        assert!(o.contains(r#"<a href="/sessions?tab=models" aria-current="page">Models</a>"#), "{o}");
        assert!(o.contains(r#"<a href="/sessions">Sessions</a>"#), "{o}");
        assert_eq!(wrap(Page::Todo, "", "<h1>Needs you</h1>".into()), "<h1>Needs you</h1>");
    }
}
