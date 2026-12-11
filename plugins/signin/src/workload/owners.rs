//! Recording the owners of nodes confirmed before owners were recorded (sc-10377): `GET /workload/owners` lists a
//! tenant's pinned keys with no owner on record (`owner_at` 0) beside the owner the control plane names for each now,
//! and `POST /workload/owners` records them, all with one passkey sign-in, as the single confirm records one. Only the
//! owner the page showed is recorded, only for a key that's still pinned without one, and only while the control plane
//! still names the same enrolment: anything else is left for the single confirm (`fleetlayer identity enrol`).

use super::*;
use fleetlayer_web::MESSAGE_SLOT;

/// The most nodes one batch records.
const MAX_BATCH: usize = 500;

/// A node waiting for its owner, as the page lists it.
struct Waiting {
    kid: String,
    node: String,
    /// The owner's ID to record (None: nobody's, the admins').
    owner: Option<String>,
    label: String,
    /// The enrolment the control plane names now (equal to the pin's when listed): checked again under the lock.
    enrolment: String,
}

/// The pins of `tenant` with no owner on record, each with the owner the control plane names now; and the nodes that
/// can't be recorded here, with why. Err: the control plane can't be reached.
async fn waiting(app: &App, w: &Workload, tenant: &str) -> Result<(Vec<Waiting>, Vec<(String, String)>), ()> {
    let pins: Vec<(String, Pinned)> = w
        .pins
        .lock()
        .await
        .keys
        .iter()
        .filter(|(_, p)| p.tenant == tenant && p.owner_at <= 0)
        .map(|(k, p)| (k.clone(), p.clone()))
        .collect();
    let (mut ok, mut not) = (vec![], vec![]);
    for (kid, p) in pins {
        match app.control.workload_check(tenant, &p.node, None).await {
            Ok(crate::control::WorkloadCheck::Allowed { owner, owner_id, enrolment, .. })
                if !enrolment.is_empty() && enrolment == p.enrolment =>
            {
                let id = Some(owner_id).filter(|o| !o.is_empty());
                let label = owner_label(id.as_deref(), &owner);
                ok.push(Waiting { kid, node: p.node, owner: id, label, enrolment });
            }
            Ok(crate::control::WorkloadCheck::Allowed { .. }) => {
                not.push((p.node, "it was enrolled again since its key was confirmed: confirm it on its own".into()));
            }
            Ok(crate::control::WorkloadCheck::NotEnrolled(why) | crate::control::WorkloadCheck::Refused(why)) => {
                not.push((p.node, why));
            }
            Err(_) => return Err(()),
        }
    }
    ok.sort_by(|a, b| a.node.cmp(&b.node));
    Ok((ok, not))
}

/// `GET /workload/owners`: for each fleet the person is an admin of, the nodes trusted here with no owner on record,
/// each with the owner it would get, and one button that records them all.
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
            format!("/login?return={}", form_urlencoded::byte_serialize(b"/workload/owners").collect::<String>());
        return page(
            StatusCode::OK,
            "Sign in to record owners",
            &format!(
                "<p>Recording machines' owners needs your passkey, used now.</p>\
                 <a class=\"btn btn-primary btn-block\" href=\"{}\">Sign in with your passkey</a>",
                esc(&login)
            ),
        );
    };
    let Ok(Some(person)) = app.control.person(&session.person).await else {
        return page(StatusCode::SERVICE_UNAVAILABLE, "Try again soon", "<p>Sign-in can't reach Fleetlayer now.</p>");
    };
    let admin_of: Vec<_> = person.tenants.iter().filter(|m| administers(&app, &person, &m.tenant).is_ok()).collect();
    if admin_of.is_empty() {
        return page(
            StatusCode::FORBIDDEN,
            "Not yours to record",
            "<p>Only an admin of a fleet can record its machines' owners.</p>",
        );
    }
    let one = admin_of.len() == 1;
    let mut body = String::new();
    for m in &admin_of {
        let Ok((ok, not)) = waiting(&app, w, &m.tenant).await else {
            return page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Try again soon",
                "<p>Sign-in can't reach Fleetlayer now.</p>",
            );
        };
        if !one {
            body.push_str(&format!("<h2>{}</h2>", esc(&m.name)));
        }
        if ok.is_empty() && not.is_empty() {
            body.push_str("<p>Every machine trusted here has its owner on record.</p>");
            continue;
        }
        let rows: String = ok
            .iter()
            .map(|x| {
                let item = json!({"kid": x.kid, "owner": x.owner, "node": x.node}).to_string();
                format!(
                    "<li><label><input type=\"checkbox\" checked data-for=\"{}\" data-item=\"{}\"> \
                     <strong>{}</strong> <code>{}</code>: {}</label></li>",
                    esc(&m.tenant),
                    esc(&item),
                    esc(&x.node),
                    esc(&x.kid),
                    esc(&x.label)
                )
            })
            .collect();
        if !ok.is_empty() {
            body.push_str(&format!(
                "<p>These machines' keys were confirmed before owners were recorded. Check each owner is right: \
                 recording gives each checked machine the owner shown. Uncheck any that's wrong, and fix who owns it \
                 in the access policy first.</p><ul>{rows}</ul>\
                 <button class=\"btn btn-primary btn-block\" data-tenant=\"{}\">Record the checked owners ({} listed)</button>",
                esc(&m.tenant),
                ok.len(),
            ));
        }
        if !not.is_empty() {
            let rows: String =
                not.iter().map(|(n, why)| format!("<li><strong>{}</strong>: {}</li>", esc(n), esc(why))).collect();
            body.push_str(&format!(
                "<p>Not here (run <code>fleetlayer identity enrol</code> on each and confirm it):</p><ul>{rows}</ul>"
            ));
        }
    }
    page_with(
        StatusCode::OK,
        Some(Mark::Key),
        "Record machines' owners",
        &format!(
            "{body}{MESSAGE_SLOT}\
             <script>document.querySelectorAll('[data-tenant]').forEach(b => b.addEventListener('click', async () => {{\
               b.disabled = true;\
               const r = await fetch('/workload/owners', {{method: 'POST', headers: {{'content-type': 'application/json'}},\
                 body: JSON.stringify({{tenant: b.dataset.tenant, nodes: [...document.querySelectorAll('input[data-for]')]\
                   .filter(i => i.dataset.for === b.dataset.tenant && i.checked).map(i => JSON.parse(i.dataset.item))}})}});\
               const j = await r.json().catch(() => ({{}}));\
               if (!r.ok) {{ b.disabled = false; showMessage('error', j.error || 'That didn\\'t work: reload and try again.'); return; }}\
               if (!j.skipped.length) {{\
                 const card = document.querySelector('.login-card');\
                 card.innerHTML = '{done_mark}<h1>Owners recorded</h1><p></p><p class=\"sub\">You can close this tab.</p>';\
                 card.querySelector('p').textContent = j.recorded.length === 1 ? 'Recorded the owner of 1 machine.' : 'Recorded the owners of ' + j.recorded.length + ' machines.';\
                 document.title = 'Owners recorded';\
                 return;\
               }}\
               document.querySelectorAll('input[data-for]').forEach(i => {{ if (j.recorded.includes(JSON.parse(i.dataset.item).node)) i.closest('li').remove(); }});\
               b.disabled = false;\
               showMessage('warning', (j.recorded.length ? 'Recorded ' + j.recorded.length + '. ' : '') + 'Not recorded: ' + j.skipped.map(s => s.node + ' (' + s.why + ')').join(', '));\
             }}));</script>",
            done_mark = Mark::Ok.html(),
        ),
    )
}

#[derive(Deserialize)]
pub struct Item {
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

/// `POST /workload/owners` (JSON, from the page above): `{recorded: [node], skipped: [{node, why}]}`.
pub async fn post(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<Batch>) -> Response {
    let Some(w) = &app.workload else { return off() };
    let (_, person) = match batch_admin(&app, &headers, &b.tenant, b.nodes.len(), MAX_BATCH).await {
        Ok(x) => x,
        Err((status, why)) => return bad(status, why),
    };
    // What the control plane names now, for the pins still waiting: the page's word counts only where it matches.
    let Ok((now_waiting, _)) = waiting(&app, w, &b.tenant).await else {
        return bad(StatusCode::SERVICE_UNAVAILABLE, "sign-in can't reach Fleetlayer now");
    };
    let now = now_ms();
    let (mut recorded, mut skipped) = (vec![], vec![]);
    {
        let mut pins = w.pins.lock().await;
        for item in &b.nodes {
            let shown = item.owner.clone().filter(|o| !o.is_empty());
            let Some(x) = now_waiting.iter().find(|x| x.kid == item.kid) else {
                let node = pins.keys.get(&item.kid).map_or_else(|| item.kid.clone(), |p| p.node.clone());
                skipped.push((node, "not waiting for an owner here now".to_string()));
                continue;
            };
            if x.owner != shown {
                skipped.push((x.node.clone(), "its owner changed since the page loaded: reload it".into()));
                continue;
            }
            // Still the same pin, still without an owner (the lock is held from here to the save).
            let Some(p) = pins
                .keys
                .get_mut(&item.kid)
                .filter(|p| p.tenant == b.tenant && p.owner_at <= 0 && p.enrolment == x.enrolment)
            else {
                skipped.push((x.node.clone(), "not waiting for an owner here now".into()));
                continue;
            };
            p.owner = x.owner.clone();
            p.owner_at = now;
            recorded.push(x);
        }
        if !recorded.is_empty()
            && let Err(err) = w.save(&pins)
        {
            tracing::error!("saving the pinned node keys: {err:#}");
            return bad(StatusCode::INTERNAL_SERVER_ERROR, "the owners couldn't be saved");
        }
    }
    for x in &recorded {
        let detail = format!(
            "node {} key {} owner {} (recorded in a batch on /workload/owners)",
            x.node,
            x.kid,
            x.owner.as_deref().unwrap_or("none (the admins')")
        );
        app.control.event(&b.tenant, &person.id, "workload_owner_recorded", None, &detail).await;
    }
    tracing::info!(tenant = %b.tenant, recorded = recorded.len(), skipped = skipped.len(), "owners recorded for nodes confirmed before owners were");
    Json(json!({
        "recorded": recorded.iter().map(|x| x.node.clone()).collect::<Vec<_>>(),
        "skipped": skipped.iter().map(|(node, why)| json!({"node": node, "why": why})).collect::<Vec<_>>(),
    }))
    .into_response()
}
