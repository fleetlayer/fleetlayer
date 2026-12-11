//! Confirming many nodes' keys at once (sc-11680): `GET /workload/confirm` with no code lists every node waiting, for
//! each fleet the person is an admin of, and `POST /workload/confirm_many` confirms the ticked ones, all with one
//! passkey sign-in, as the single confirm (`?code=`) confirms one.
//!
//! Nobody compares twenty fingerprints by hand, so each request's key is checked against the key the node proved it
//! holds on its link to the control plane (`signKey` in `workload_check`): a request whose key matches is ticked; one
//! with another key, or none on record, or a key trusted for another node, is listed unticked with why, to compare by
//! hand (`fleetlayer identity status` on the node). A request made by someone else, with their own key, never matches
//! unless the control plane lies about the node's key, so the control plane's word ticks a row only where the sign-in
//! service trusts it (`workload: untrusted_control_plane:`, on by default for a hosted plane's address), and never a
//! row that replaces a key already confirmed for its node: a lying plane could otherwise take over an existing node with
//! an admin's routine click (hosted audit, sc-11713). Untrusted, the page shows nothing of the plane's verdict.
//!
//! What's confirmed is re-checked on the post, request by request: still waiting, asked before the passkey was used,
//! still enrolled in the fleet, and with the owner the page showed.

use super::*;
use fleetlayer_web::MESSAGE_SLOT;

/// The most nodes one batch confirms.
const MAX_BATCH: usize = 500;

/// How a waiting request's key compares with the key the control plane has for the node.
#[derive(Debug, PartialEq)]
enum KeyCheck {
    /// The key the node proved on its link.
    Matches,
    /// The control plane has another key for it (its fingerprint).
    Other(String),
    /// The control plane has no key on record for it.
    Unknown,
}

/// A node waiting in one fleet, as the page lists it.
struct Row {
    node: String,
    kid: String,
    /// The owner's ID to record (None: nobody's, the admins').
    owner: Option<String>,
    label: String,
    seen: Assessed,
}

/// What the page knows about a request's key: how it compares with the control plane's, and what to know before
/// confirming it.
struct Assessed {
    check: KeyCheck,
    /// Each with whether it's a warning (shown in bold).
    notes: Vec<(bool, String)>,
    /// It replaces a key already confirmed for its node.
    replaces: bool,
}

impl Assessed {
    /// Ticked when the control plane, trusted to, vouches for the key of a node that has none confirmed yet, and it
    /// isn't another node's key.
    fn ticked(&self, trusted: bool) -> bool {
        trusted && self.check == KeyCheck::Matches && !self.replaces && !self.notes.iter().any(|(warn, _)| *warn)
    }
}

/// How `e`'s key stands, against the key the control plane names for its node and the keys confirmed here.
fn assess(pins: &Pins, e: &Enrolling, tenant: &str, plane_key: &str) -> Assessed {
    let check = match wl::public_key(plane_key) {
        Ok(raw) if wl::fingerprint(&raw) == e.kid => KeyCheck::Matches,
        Ok(raw) => KeyCheck::Other(wl::fingerprint(&raw)),
        Err(_) => KeyCheck::Unknown,
    };
    let mut notes = vec![];
    if let Some(other) = pins.keys.get(&e.kid).filter(|p| p.node != e.node) {
        notes.push((
            true,
            format!("This key is trusted for the machine {} already: confirming moves it to {}.", other.node, e.node),
        ));
    }
    let old = pins.keys.iter().find(|(k, p)| p.node == e.node && p.tenant == tenant && **k != e.kid);
    if let Some((old, _)) = old {
        notes.push((
            false,
            format!("It replaces the key {old} this machine had: tick it only if you gave it a new one."),
        ));
    }
    Assessed { check, notes, replaces: old.is_some() }
}

/// The nodes waiting in `tenant`: each request whose node the control plane says is enrolled there, with the owner it
/// would get and how its key compares. Err: the control plane can't be
/// reached.
async fn rows(app: &App, w: &Workload, tenant: &str) -> Result<Vec<Row>, ()> {
    let mut out = vec![];
    for e in w.waiting_enrolments(now_ms()).await {
        let (owner, named, plane_key) = match app.control.workload_check(tenant, &e.node, None).await {
            Ok(crate::control::WorkloadCheck::Allowed { owner, owner_id, sign_key, enrolment, .. })
                if !enrolment.is_empty() =>
            {
                (Some(owner_id).filter(|o| !o.is_empty()), owner, sign_key)
            }
            // Not one of this fleet's nodes: not listed here (anyone can ask in any node's name).
            Ok(_) => continue,
            Err(_) => return Err(()),
        };
        let seen = assess(&*w.pins.lock().await, &e, tenant, &plane_key);
        let mut label = short_owner(owner.as_deref(), &named);
        let recorded = w.pins.lock().await.keys.values().find(|p| p.node == e.node && p.tenant == tenant).cloned();
        if let Some(r) = recorded.filter(|r| r.owner_at > 0 && r.owner != owner) {
            label = format!("{label}, handed over from {}", short_owner(r.owner.as_deref(), ""));
        }
        out.push(Row { node: e.node, kid: e.kid, owner, label, seen });
    }
    out.sort_by(|a, b| a.node.cmp(&b.node));
    Ok(out)
}

/// Who owns a machine, as a row shows it: a person's handle, a team, everyone, or nobody (the admins'). The ID recorded
/// stays in the row's data, never on screen.
fn short_owner(owner: Option<&str>, named: &str) -> String {
    match owner {
        None => "nobody: the admins'".into(),
        Some("tenant") => "everyone".into(),
        Some(o) => match (o.split_once(':'), named.strip_prefix("person:")) {
            (Some(("team", team)), _) => format!("team {team}"),
            (_, Some(handle)) => handle.to_string(),
            _ => o.to_string(),
        },
    }
}

/// A fingerprint kept whole, wrapping only after a colon on a narrow screen.
fn fingerprint(fp: &str) -> String {
    format!("<code class=\"fp\">{}</code>", esc(fp).replace(':', ":<wbr>"))
}

/// A warning line under a row, in the warning colour with its icon.
fn warn_line(text: &str) -> String {
    format!(
        "<p class=\"row-warn\"><svg class=\"i\" viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M12 4 3 20h18Z\"/>\
         <path d=\"M12 10v4M12 17v.5\"/></svg><span>{}</span></p>",
        esc(text)
    )
}

/// One row of the list: a checkbox (ticked when the key matches, on a trusted plane), the machine's name and owner,
/// its fingerprint, and what to know before ticking it. A matching key needs no words: the tick says it.
fn row_html(tenant: &str, r: &Row, trusted: bool) -> String {
    let item = json!({"node": r.node, "kid": r.kid, "owner": r.owner}).to_string();
    let mut lines = String::new();
    // Untrusted, the plane's verdict isn't shown: it could put "matches" on whichever row it chose.
    if trusted {
        match &r.seen.check {
            KeyCheck::Matches => {}
            KeyCheck::Other(fp) => {
                lines.push_str(&warn_line(
                    "Fleetlayer knows this machine by another key. Confirm only if you gave it a new one.",
                ));
                lines.push_str(&format!("<p class=\"row-note\">Was {}</p>", fingerprint(fp)));
            }
            KeyCheck::Unknown => lines.push_str("<p class=\"row-note\">Fleetlayer has no key on record for it.</p>"),
        }
    }
    for (warn, n) in &r.seen.notes {
        if *warn {
            lines.push_str(&warn_line(n));
        } else {
            lines.push_str(&format!("<p class=\"row-note\">{}</p>", esc(n)));
        }
    }
    format!(
        "<li><label><input type=\"checkbox\"{} data-for=\"{}\" data-item=\"{}\"><span class=\"row-name\">\
         <strong>{}</strong> <span class=\"row-owner\">{}</span></span></label>{}{lines}</li>",
        if r.seen.ticked(trusted) { " checked" } else { "" },
        esc(tenant),
        esc(&item),
        esc(&r.node),
        esc(&r.label),
        fingerprint(&r.kid),
    )
}

/// Whether `waiting` requests fill three-quarters of the list's room ([`PENDING_MAX`](super::PENDING_MAX)).
fn nearly_full(waiting: usize) -> bool {
    waiting * 4 >= super::PENDING_MAX * 3
}

/// The button's words for `n` ticked machines (the page's script keeps them current as boxes change).
fn confirm_label(n: usize) -> String {
    match n {
        0 => "Tick a machine to confirm".into(),
        1 => "Confirm 1 machine".into(),
        n => format!("Confirm {n} machines"),
    }
}

/// `GET /workload/confirm`: for each fleet the person is an admin of, every node waiting for its key to be confirmed,
/// and one button that confirms the ticked ones.
pub async fn page_get(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let Some(w) = &app.workload else { return off() };
    let fresh = vouching(&app, &headers, 0).await;
    if fresh.is_none()
        && let Some(why) = held_note(&app, &headers).await
    {
        return page(StatusCode::FORBIDDEN, "Your passkey isn't approved yet", &format!("<p>{}</p>", esc(&why)));
    }
    let Some((session, _)) = fresh else {
        let login =
            format!("/login?return={}", form_urlencoded::byte_serialize(b"/workload/confirm").collect::<String>());
        return page(
            StatusCode::OK,
            "Sign in to confirm machines",
            &format!(
                "<p>To confirm machines, sign in again with your passkey. Signing in through another provider isn't \
                 enough.</p>\
                 <a class=\"btn btn-primary btn-block\" href=\"{}\">Sign in with your passkey</a>",
                esc(&login)
            ),
        );
    };
    let unreachable =
        || page(StatusCode::SERVICE_UNAVAILABLE, "Try again soon", "<p>Sign-in can't reach Fleetlayer now.</p>");
    let Ok(Some(person)) = app.control.person(&session.person).await else { return unreachable() };
    let admin_of: Vec<_> = person.tenants.iter().filter(|m| administers(&app, &person, &m.tenant).is_ok()).collect();
    if admin_of.is_empty() {
        let why = person
            .tenants
            .iter()
            .filter(|m| m.role == "admin")
            .find_map(|m| administers(&app, &person, &m.tenant).err())
            .unwrap_or_else(|| "only an admin of a fleet can confirm its machines' keys".into());
        return page(StatusCode::FORBIDDEN, "Not yours to confirm", &format!("<p>{}</p>", esc(&why)));
    }
    let one = admin_of.len() == 1;
    let mut body = String::new();
    for m in &admin_of {
        let Ok(rows) = rows(&app, w, &m.tenant).await else { return unreachable() };
        if !one {
            body.push_str(&format!("<h2>{}</h2>", esc(&m.name)));
        }
        if rows.is_empty() {
            body.push_str("<p>No machine is waiting to be confirmed.</p>");
            continue;
        }
        let trusted = !w.untrusted_control_plane;
        let ticked = rows.iter().filter(|r| r.seen.ticked(trusted)).count();
        let list: String = rows.iter().map(|r| row_html(&m.tenant, r, trusted)).collect();
        let how = if trusted {
            ""
        } else {
            " This sign-in service doesn't take the control plane's word for a machine's key, so nothing comes ticked."
        };
        body.push_str(&format!(
            "<p>Confirm a machine when its fingerprint matches what <code>fleetlayer identity status</code> shows on \
             it.{how}</p><ul class=\"waiting\">{list}</ul>\
             <button class=\"btn btn-primary btn-block\" data-tenant=\"{}\"{}>{}</button>",
            esc(&m.tenant),
            if ticked == 0 { " disabled" } else { "" },
            confirm_label(ticked),
        ));
    }
    // Requests naming machines that aren't the admin's are never listed or counted: on a sign-in service several
    // organisations share, a count would tell an admin how many machines wait in the others' fleets (sc-11828). What
    // the admin needs is only that new machines may be refused for want of room, which any machine can learn anyway
    // by asking and getting a 429: said once the list is three-quarters full.
    if nearly_full(w.waiting_enrolments(now_ms()).await.len()) {
        body.push_str(
            "<p class=\"row-warn\"><svg class=\"i\" viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M12 4 3 20h18Z\"/>\
             <path d=\"M12 10v4M12 17v.5\"/></svg><span>The waiting list is nearly full, so a new machine may be turned \
             away for up to a day while older requests expire. Machines from other fleets wait here too, so you see \
             only part of the list.</span></p>",
        );
    }
    page_with(
        StatusCode::OK,
        Some(Mark::Key),
        "Confirm machines' keys",
        &format!(
            "{body}{MESSAGE_SLOT}\
             <script>const label = n => n === 1 ? 'Confirm 1 machine' : n ? 'Confirm ' + n + ' machines' : 'Tick a machine to confirm';\
             const boxes = t => [...document.querySelectorAll('input[data-for]')].filter(i => i.dataset.for === t && i.checked && !i.disabled);\
             const recount = b => {{ const n = boxes(b.dataset.tenant).length; b.textContent = label(n); b.disabled = !n; }};\
             document.querySelectorAll('input[data-for]').forEach(i => i.addEventListener('change', () =>\
               document.querySelectorAll('[data-tenant]').forEach(recount)));\
             document.querySelectorAll('[data-tenant]').forEach(b => b.addEventListener('click', async () => {{\
               const picked = boxes(b.dataset.tenant);\
               if (!picked.length) return;\
               b.disabled = true;\
               const r = await fetch('/workload/confirm_many', {{method: 'POST', headers: {{'content-type': 'application/json'}},\
                 body: JSON.stringify({{tenant: b.dataset.tenant, nodes: picked.map(i => JSON.parse(i.dataset.item))}})}});\
               const j = await r.json().catch(() => ({{}}));\
               b.disabled = false;\
               if (!r.ok) {{ showMessage('error', j.error || 'That didn\\'t work: reload and try again.'); return; }}\
               picked.filter(i => j.confirmed.includes(JSON.parse(i.dataset.item).node)).forEach(i => i.closest('li').remove());\
               const names = list => list.length < 2 ? list.join('') : list.slice(0, -1).join(', ') + ' and ' + list[list.length - 1];\
               if (!j.skipped.length && !document.querySelector('input[data-for]')) {{\
                 const card = document.querySelector('.login-card');\
                 card.innerHTML = '{done_mark}<h1></h1><p></p><p class=\"sub\">You can close this tab.</p>';\
                 card.querySelector('h1').textContent = j.confirmed.length === 1 ? 'Machine confirmed' : 'Machines confirmed';\
                 card.querySelector('p').textContent = 'Confirmed ' + names(j.confirmed) + '. ' + (j.confirmed.length === 1 ? 'It signs in' : 'They sign in') + ' with their own keys now.';\
                 document.title = card.querySelector('h1').textContent;\
                 return;\
               }}\
               document.querySelectorAll('ul.waiting').forEach(ul => {{ if (!ul.children.length) {{ const p = document.createElement('p'); p.textContent = 'No machine is waiting to be confirmed.'; ul.replaceWith(p); }} }});\
               document.querySelectorAll('[data-tenant]').forEach(x => {{ if (!document.querySelector('input[data-for=\"' + x.dataset.tenant + '\"]')) x.remove(); else recount(x); }});\
               showMessage(j.skipped.length ? 'warning' : 'success', (j.confirmed.length ? 'Confirmed ' + names(j.confirmed) + '.' : '') + (j.skipped.length ? ' Not confirmed: ' + j.skipped.map(s => s.node + ' (' + s.why + ')').join(', ') : ''));\
             }}));</script>",
            done_mark = Mark::Ok.html(),
        ),
    )
}

#[derive(Deserialize)]
pub struct Item {
    node: String,
    kid: String,
    /// The owner the page showed (None: nobody's).
    #[serde(default)]
    owner: Option<String>,
}

#[derive(Deserialize)]
pub struct Batch {
    tenant: String,
    nodes: Vec<Item>,
}

/// `POST /workload/confirm_many` (JSON, from the page above): `{confirmed: [node], skipped: [{node, why}]}`.
pub async fn post(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<Batch>) -> Response {
    let Some(w) = &app.workload else { return off() };
    let (session, person) = match batch_admin(&app, &headers, &b.tenant, b.nodes.len(), MAX_BATCH).await {
        Ok(x) => x,
        Err((status, why)) => return bad(status, why),
    };
    let now = now_ms();
    let waiting = w.waiting_enrolments(now).await;
    let (mut confirmed, mut skipped) = (vec![], vec![]);
    for item in &b.nodes {
        let mut skip = |why: &str| skipped.push(json!({"node": item.node, "why": why}));
        let Some(e) = waiting.iter().find(|e| e.node == item.node && e.kid == item.kid) else {
            skip("it isn't waiting now");
            continue;
        };
        // The passkey vouches only for what had asked before it was used.
        if session.verified_at < e.created {
            skip("it asked after you signed in: sign in with your passkey again");
            continue;
        }
        let (enrolment, owner, plane_key) = match app.control.workload_check(&b.tenant, &e.node, None).await {
            Ok(crate::control::WorkloadCheck::Allowed { enrolment, owner_id, sign_key, .. })
                if !enrolment.is_empty() =>
            {
                (enrolment, Some(owner_id).filter(|o| !o.is_empty()), sign_key)
            }
            Ok(_) => {
                skip("it isn't one of this fleet's nodes now");
                continue;
            }
            Err(_) => {
                skip("sign-in can't reach Fleetlayer now");
                continue;
            }
        };
        if owner != item.owner.clone().filter(|o| !o.is_empty()) {
            skip("its owner changed since the page loaded: reload it");
            continue;
        }
        // For the audit log: whether the page ticked it, or the admin did against what it said.
        let how = {
            let seen = assess(&*w.pins.lock().await, e, &b.tenant, &plane_key);
            if seen.ticked(!w.untrusted_control_plane) {
                "ticked by the page: its key matched the control plane's".to_string()
            } else {
                let key = match &seen.check {
                    KeyCheck::Matches if w.untrusted_control_plane => "the control plane isn't trusted here",
                    KeyCheck::Matches => "its key matched the control plane's",
                    KeyCheck::Other(_) => "the control plane named another key",
                    KeyCheck::Unknown => "the control plane had no key on record",
                };
                let replaces = if seen.replaces { ", it replaced a confirmed key" } else { "" };
                format!("ticked by hand: {key}{replaces}")
            }
        };
        let Some(e) = w.take_enrolment_of(&e.node, &e.kid, now).await else {
            skip("it isn't waiting now");
            continue;
        };
        if let Err((_, why)) = w.pin(&e, &b.tenant, &person.id, enrolment, owner.clone(), now).await {
            skip(why);
            continue;
        }
        let detail = format!(
            "node {} key {} owner {} (confirmed in a batch on /workload/confirm, {how})",
            e.node,
            e.kid,
            owner.as_deref().unwrap_or("none (the admins')")
        );
        app.control.event(&b.tenant, &person.id, "workload_key_confirmed", None, &detail).await;
        confirmed.push(e.node);
    }
    tracing::info!(tenant = %b.tenant, confirmed = confirmed.len(), skipped = skipped.len(), "nodes' workload keys confirmed in a batch");
    Json(json!({"confirmed": confirmed, "skipped": skipped})).into_response()
}
