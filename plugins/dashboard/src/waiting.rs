//! What waits on the viewer, as the dashboard counts it: the Questions item's number in the sidebar, and the tab's
//! count (its title and its icon's badge, drawn by `crates/fleetlayer-tab-badge`).

use axum::http::HeaderValue;
use axum::response::Response;

/// What waits on the viewer: the questions and prompts on the Questions page, and everything they can answer from
/// here, those and the requests waiting for their approval (the count on the tab's icon and in its title).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Counts {
    pub questions: usize,
    pub waiting: usize,
}

impl Counts {
    /// `questions` waiting on the viewer, and the pending requests they may decide here (`can_act`).
    pub fn of(questions: usize, s: &crate::model::Snapshot, can_act: bool) -> Counts {
        let approvals = if can_act { s.pending_approvals().iter().filter(|a| a.may_decide).count() } else { 0 };
        Counts { questions, waiting: questions + approvals + s.limits.len() }
    }

    /// The live view's headers: the sidebar's count and the tab's.
    pub fn headers(self, r: &mut Response) {
        r.headers_mut().insert("x-fleetlayer-questions", HeaderValue::from(self.questions));
        r.headers_mut().insert("x-fleetlayer-waiting", HeaderValue::from(self.waiting));
    }
}

/// A page with everything waiting on the viewer by Needs you in its sidebar, and what they can answer in its title
/// and on its tab's icon (drawn by dashboard.js from `data-waiting`).
pub(crate) fn with_counts(page: String, n: Counts) -> String {
    let mut page = page;
    if n.waiting > 0 {
        let q = n.waiting;
        page = page.replacen(
            crate::web::QUESTIONS_COUNT,
            &format!(r#"<span class="nav-count" data-questions aria-label="{q} waiting">{q}</span>"#),
            1,
        );
    }
    if n.waiting > 0 {
        let w = n.waiting;
        let label = if w > 99 { "99+".to_string() } else { w.to_string() };
        // The body's attribute alone, whatever else the body carries (framed, the assets' build).
        page = page.replacen(r#" data-waiting="0">"#, &format!(r#" data-waiting="{w}">"#), 1);
        page = page.replacen("<title>", &format!("<title>({label}) "), 1);
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tab's count is what the viewer can answer here: the questions and prompts waiting on them, and the pending
    /// requests they may decide, only where the dashboard lets them act; a request someone else decides, or one
    /// already decided, doesn't count.
    #[test]
    fn the_tab_counts_what_the_viewer_can_answer_here() {
        let approval = |id: &str, status: &str, may: bool| -> crate::model::Approval {
            serde_json::from_value(serde_json::json!({"id": id, "status": status, "mayDecide": may})).unwrap()
        };
        let s = crate::model::Snapshot {
            approvals: vec![
                approval("a1", "pending", true),
                approval("a2", "pending", true),
                approval("a3", "pending", false),
                approval("a4", "approved", true),
            ],
            ..Default::default()
        };
        assert_eq!(Counts::of(3, &s, true), Counts { questions: 3, waiting: 5 });
        assert_eq!(Counts::of(3, &s, false), Counts { questions: 3, waiting: 3 }, "can't decide here");
        assert_eq!(Counts::of(0, &crate::model::Snapshot::default(), true), Counts::default());
    }

    /// The count is on the page as it's served (title and `data-waiting`, for the icon), and nothing at zero.
    #[test]
    fn a_page_carries_its_counts() {
        let page = format!(
            "<head><title>Questions · Fleetlayer</title></head><body class=\"app\" data-waiting=\"0\">{}",
            crate::web::QUESTIONS_COUNT
        );
        let none = with_counts(page.clone(), Counts::default());
        assert_eq!(none, page);
        let some = with_counts(page.clone(), Counts { questions: 2, waiting: 3 });
        assert!(some.contains("<title>(3) Questions · Fleetlayer</title>"), "{some}");
        assert!(some.contains(r#"data-waiting="3""#) && some.contains(r#"aria-label="3 waiting">3<"#), "{some}");
        let many = with_counts(page, Counts { questions: 0, waiting: 120 });
        assert!(many.contains("<title>(99+) ") && many.contains(r#"data-waiting="120""#), "{many}");
    }
}
