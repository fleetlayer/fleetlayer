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
            format!("This key is trusted for the node {} already: confirming moves it to {}.", other.node, e.node),
        ));
    }
    let old = pins.keys.iter().find(|(k, p)| p.node == e.node && p.tenant == tenant && **k != e.kid);
    if let Some((old, _)) = old {
        notes.push((
            false,
            format!("It replaces the key {old} this node had: tick it only if you gave the node a new key."),
        ));
    }
    Assessed { check, notes, replaces: old.is_some() }
}

/// The nodes waiting in `tenant`: each request whose node the control plane says is enrolled there, with the owner it
/// would get and how its key compares; and the keys of the requests not listed. Err: the control plane can't be
/// reached.
async fn rows(app: &App, w: &Workload, tenant: &str) -> Result<(Vec<Row>, Vec<String>), ()> {
    let (mut out, mut not) = (vec![], vec![]);
    for e in w.waiting_enrolments(now_ms()).await {
        let (owner, named, plane_key) = match app.control.workload_check(tenant, &e.node, None).await {
            Ok(crate::control::WorkloadCheck::Allowed { owner, owner_id, sign_key, enrolment, .. })
                if !enrolment.is_empty() =>
            {
                (Some(owner_id).filter(|o| !o.is_empty()), owner, sign_key)
            }
            // Not one of this fleet's nodes: not listed here (anyone can ask in any node's name), only counted.
            Ok(_) => {
                not.push(e.kid);
                continue;
            }
            Err(_) => return Err(()),
        };
        let seen = assess(&*w.pins.lock().await, &e, tenant, &plane_key);
        let mut label = owner_label(owner.as_deref(), &named);
        let recorded = w.pins.lock().await.keys.values().find(|p| p.node == e.node && p.tenant == tenant).cloned();
        if let Some(r) = recorded.filter(|r| r.owner_at > 0 && r.owner != owner) {
            label = format!("{label}, handed over from {}", owner_label(r.owner.as_deref(), ""));
        }
        out.push(Row { node: e.node, kid: e.kid, owner, label, seen });
    }
    out.sort_by(|a, b| a.node.cmp(&b.node));
    Ok((out, not))
}

/// One row of the list: a checkbox (ticked when its key matches), the node, its fingerprint, its owner and any notes.
fn row_html(tenant: &str, r: &Row, trusted: bool) -> String {
    let item = json!({"node": r.node, "kid": r.kid, "owner": r.owner}).to_string();
    let key = match &r.seen.check {
        // Untrusted, the plane's verdict isn't shown: it could put "matches" on whichever row it chose.
        _ if !trusted => "compare the fingerprint with <code>fleetlayer identity status</code> on it".to_string(),
        KeyCheck::Matches => "matches the key it uses with Fleetlayer".to_string(),
        KeyCheck::Other(fp) => format!(
            "<strong>Fleetlayer knows this node by another key</strong> (<code>{}</code>): don't confirm unless you gave \
             it a new key on purpose and its <code>fleetlayer identity status</code> shows the one above",
            esc(fp)
        ),
        KeyCheck::Unknown => "Fleetlayer has no key on record for it: compare the fingerprint with \
                              <code>fleetlayer identity status</code> on it"
            .to_string(),
    };
    let notes: String = r
        .seen
        .notes
        .iter()
        .map(|(warn, n)| if *warn { format!(" <strong>{}</strong>", esc(n)) } else { format!(" {}", esc(n)) })
        .collect();
    format!(
        "<li><label><input type=\"checkbox\"{} data-for=\"{}\" data-item=\"{}\"> <strong>{}</strong> <code>{}</code></label>\
         <br>Owner: {}. Key: {key}.{notes}</li>",
        if r.seen.ticked(trusted) { " checked" } else { "" },
        esc(tenant),
        esc(&item),
        esc(&r.node),
        esc(&r.kid),
        esc(&r.label),
    )
}

/// The button's words for `n` ticked nodes (the page's script keeps them current as boxes change).
fn confirm_label(n: usize) -> String {
    match n {
        0 => "Confirm nodes".into(),
        1 => "Confirm 1 node".into(),
        n => format!("Confirm {n} nodes"),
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
            "Sign in to confirm nodes",
            &format!(
                "<p>To confirm nodes, sign in again with your passkey. Signing in through another provider isn't \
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
            .unwrap_or_else(|| "only an admin of a fleet can confirm its nodes' keys".into());
        return page(StatusCode::FORBIDDEN, "Not yours to confirm", &format!("<p>{}</p>", esc(&why)));
    }
    let one = admin_of.len() == 1;
    let mut body = String::new();
    let (mut listed, mut unlisted) = (std::collections::HashSet::new(), std::collections::HashSet::new());
    for m in &admin_of {
        let Ok((rows, not)) = rows(&app, w, &m.tenant).await else { return unreachable() };
        listed.extend(rows.iter().map(|r| r.kid.clone()));
        unlisted.extend(not);
        if !one {
            body.push_str(&format!("<h2>{}</h2>", esc(&m.name)));
        }
        if rows.is_empty() {
            body.push_str("<p>No node is waiting to be confirmed.</p>");
            continue;
        }
        let trusted = !w.untrusted_control_plane;
        let ticked = rows.iter().filter(|r| r.seen.ticked(trusted)).count();
        let list: String = rows.iter().map(|r| row_html(&m.tenant, r, trusted)).collect();
        let how = if trusted {
            "A new node whose key matches the key it uses with Fleetlayer is ticked."
        } else {
            "This sign-in service doesn't take the control plane's word for a node's key: compare each fingerprint \
             with <code>fleetlayer identity status</code> on its node, and tick the ones that match."
        };
        body.push_str(&format!(
            "<p>Each node proves who it is with its own key, which it uses for sealed messages, secrets and \
             short-lived tokens. Confirm a node when its fingerprint matches the one <code>fleetlayer identity \
             status</code> shows on it. {how}</p><ul class=\"waiting\">{list}</ul>\
             <button class=\"btn btn-primary btn-block\" data-tenant=\"{}\"{}>{}</button>",
            esc(&m.tenant),
            if ticked == 0 { " disabled" } else { "" },
            confirm_label(ticked),
        ));
    }
    // Requests naming nodes that aren't the admin's: never listed (anyone can ask in any name), but counted, so a list
    // filled with them can't hide that real nodes are refused for want of room.
    let hidden = unlisted.difference(&listed).count();
    if hidden > 0 {
        let fleet = if one { "your fleet" } else { "your fleets" };
        body.push_str(&if hidden == 1 {
            format!("<p>1 more request names a node that isn't in {fleet}, so it isn't shown.</p>")
        } else {
            format!("<p>{hidden} more requests name nodes that aren't in {fleet}, so they aren't shown.</p>")
        });
    }
    page_with(
        StatusCode::OK,
        Some(Mark::Key),
        "Confirm nodes' keys",
        &format!(
            "{body}{MESSAGE_SLOT}\
             <script>const label = n => n === 1 ? 'Confirm 1 node' : n ? 'Confirm ' + n + ' nodes' : 'Confirm nodes';\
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
               picked.filter(i => j.confirmed.includes(JSON.parse(i.dataset.item).node)).forEach(i => {{ i.checked = false; i.disabled = true; }});\
               recount(b);\
               showMessage(j.skipped.length ? 'warning' : 'success', 'Confirmed ' + j.confirmed.length + '.' + (j.skipped.length ? ' Not confirmed: ' + j.skipped.map(s => s.node + ' (' + s.why + ')').join(', ') : ''));\
             }}));</script>"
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
