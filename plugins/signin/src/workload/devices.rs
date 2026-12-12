//! A person's devices as readers of what her machines seal for her (sc-10321). Her phone adds its age recipient here:
//! it signs a [`SealKeyAdd`] with its approver key (pinned here when she confirmed it, `/stepup`), opens
//! `/account/devices/add` with it, and she confirms it with her passkey within ten minutes; it's kept by the approver
//! key, so a new sealing key from the same phone replaces its last one. Her machines ask `POST /workload/devices`
//! (signed, purpose `devices`, `aud` her ID), which answers only a node whose owner, as an admin confirmed it here, is
//! her: never the control plane's word for either. She lists and removes them at `/account/devices`; an admin of the
//! fleet can remove one, never add one.

use fleetlayer_web::MESSAGE_SLOT;
use std::path::Path as FsPath;

use base64::Engine as _;
use fleetlayer_protocol::seal_key::{self as sk, SealDevice, SealDevices, SealKeyAdd};
use sha2::Digest as _;

use super::*;

/// How long after the device signed its passkey may confirm it.
const ADD_FRESH_MS: i64 = 10 * 60_000;

/// A person's devices in one fleet, by approver key, and the version her machines floor on.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Person {
    version: u64,
    #[serde(default)]
    devices: BTreeMap<String, Stored>,
    /// The newest add's signing time per approver key, kept after a removal for as long as an add could still be
    /// confirmed: an add signed no later than one taken before (the same link shown again) is refused.
    #[serde(default)]
    signed: BTreeMap<String, i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    recipient: String,
    name: String,
    /// When she confirmed it (ms).
    at: i64,
}

/// `workload/devices.json`: everyone's devices, by `<tenant>/<person>`.
pub struct Store {
    file: std::path::PathBuf,
    people: Mutex<BTreeMap<String, Person>>,
}

fn key(tenant: &str, person: &str) -> String {
    format!("{tenant}/{person}")
}

impl Store {
    pub fn open(file: &FsPath) -> anyhow::Result<Store> {
        let people = match std::fs::read(file) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| anyhow::anyhow!("{}: {e}", file.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => anyhow::bail!("{}: {e}", file.display()),
        };
        Ok(Store { file: file.to_path_buf(), people: Mutex::new(people) })
    }

    fn save(&self, people: &BTreeMap<String, Person>) -> anyhow::Result<()> {
        crate::store::write_private(&self.file, &serde_json::to_vec_pretty(people)?)
    }

    async fn of(&self, tenant: &str, person: &str) -> Person {
        self.people.lock().await.get(&key(tenant, person)).cloned().unwrap_or_default()
    }

    /// Change one person's entry on a copy, save it, and only then take it: a failed save changes nothing, so the
    /// version never goes back below one a node has seen.
    async fn change<T>(
        &self,
        tenant: &str,
        person: &str,
        f: impl FnOnce(&mut Person) -> Result<Option<T>, String>,
    ) -> Result<Option<T>, String> {
        let mut people = self.people.lock().await;
        let k = key(tenant, person);
        let mut p = people.get(&k).cloned().unwrap_or_default();
        let Some(out) = f(&mut p)? else { return Ok(None) };
        p.version += 1;
        let horizon = now_ms() - 2 * (ADD_FRESH_MS + CLOCK_SKEW_MS);
        p.signed.retain(|kid, at| *at > horizon || p.devices.contains_key(kid));
        let mut next = people.clone();
        next.insert(k, p);
        self.save(&next).map_err(|e| {
            tracing::error!("saving the devices: {e:#}");
            "the change couldn't be saved".to_string()
        })?;
        *people = next;
        Ok(Some(out))
    }

    /// Add (or replace, by approver key) a device, confirmed at `now`; Err when she has [`sk::MAX_DEVICES`] others
    /// already, or this add was taken before.
    pub(crate) async fn add(&self, a: &SealKeyAdd, now: i64) -> Result<(), String> {
        self.change(&a.tenant, &a.person, |p| {
            if p.signed.get(&a.approver_key).is_some_and(|at| *at >= a.at) {
                return Err("this link was used already: add the device from the app again".into());
            }
            if !p.devices.contains_key(&a.approver_key) && p.devices.len() >= sk::MAX_DEVICES {
                return Err(format!("you have {} devices here already: remove one first", sk::MAX_DEVICES));
            }
            let d = Stored { recipient: a.recipient.clone(), name: a.name.clone(), at: now };
            p.devices.insert(a.approver_key.clone(), d);
            p.signed.insert(a.approver_key.clone(), a.at);
            Ok(Some(()))
        })
        .await
        .map(|_| ())
    }

    /// Remove a device; Ok(None) when there's none by that key. The version goes up even when the last one goes: a
    /// node's floor never has to go back.
    async fn remove(&self, tenant: &str, person: &str, approver: &str) -> Result<Option<Stored>, String> {
        self.change(tenant, person, |p| Ok(p.devices.remove(approver))).await
    }
}

/// A short fingerprint of a recipient, to compare with the one the phone shows: the first 8 bytes of its SHA-256, in
/// groups of four hex digits.
pub fn fingerprint(recipient: &str) -> String {
    let d = sha2::Sha256::digest(recipient.as_bytes());
    d[..8].chunks(2).map(|c| format!("{:02x}{:02x}", c[0], c[1])).collect::<Vec<_>>().join(" ")
}

/// JSON to put inside an inline `<script>`: entities aren't decoded there, so nothing is escaped as HTML, and `<`
/// (which could close the script) and the two line separators JavaScript once refused are written as escapes.
pub(crate) fn script_json(v: &Value) -> String {
    v.to_string().replace('<', "\\u003c").replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
}

/// A callback the phone named: `<scheme>://seal-key?status=…`, for a scheme on the configured list only.
fn callback(w: &Workload, scheme: &str, status: &str) -> Option<String> {
    w.device_callbacks.iter().any(|s| s == scheme).then(|| format!("{scheme}://seal-key?status={status}"))
}

/// What the phone sent: the body as it signed it, its signature, and where to send it back.
#[derive(Deserialize)]
pub struct AddForm {
    body: String,
    sig: String,
    callback: String,
}

/// The earliest passkey use that may confirm this add: a little before the phone signed it (its clock may be ahead),
/// so an older sign-in is asked for the passkey again rather than refused. 0 when the body doesn't decode (`check`
/// refuses it then).
fn confirm_after(f: &AddForm) -> i64 {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(f.body.trim_end_matches('='))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v["at"].as_i64())
        .map_or(0, |at| at - CLOCK_SKEW_MS)
}

/// The add, read and checked: well formed, for this service, signed by the approver key she confirmed here (still
/// current), and confirmed by her own passkey within ten minutes of the phone signing it.
async fn check(app: &App, w: &Workload, f: &AddForm, session: &crate::store::Session) -> Result<SealKeyAdd, String> {
    let b64 = |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).ok();
    let (Some(body), Some(sig)) = (b64(&f.body), b64(&f.sig)) else {
        return Err("this link was cut short: add the device from the app again".into());
    };
    let a: SealKeyAdd = serde_json::from_slice(&body).map_err(|_| "this link isn't one the app made".to_string())?;
    a.validate()?;
    if a.issuer != app.settings.issuer {
        return Err("this link is for another fleet's sign-in".into());
    }
    if a.person != session.person {
        return Err("this phone is someone else's: sign in as its owner".into());
    }
    let now = now_ms();
    if a.at > now + CLOCK_SKEW_MS
        || session.verified_at < a.at - CLOCK_SKEW_MS
        || session.verified_at - a.at > ADD_FRESH_MS
    {
        return Err("this link is too old: add the device from the app again".into());
    }
    let pin = current_pin(app, w, &a.approver_key).await?;
    let Some(pin) = pin.filter(|p| p.tenant == a.tenant && p.person == a.person) else {
        return Err("this phone's approver key isn't one you confirmed here: set it up to approve first".into());
    };
    let key = base64::engine::general_purpose::STANDARD.decode(&pin.sign_key).unwrap_or_default();
    if !p256_verify(&key, &sk::message(&body), &sig) {
        return Err("this link wasn't signed by your phone's approver key".into());
    }
    Ok(a)
}

/// `GET /account/devices/add?body=…&sig=…&callback=…`: what the phone asks to add, for her to confirm.
pub async fn add_page(State(app): State<Arc<App>>, headers: HeaderMap, Query(f): Query<AddForm>) -> Response {
    let Some(w) = &app.workload else { return off() };
    let Some(cancel) = callback(w, &f.callback, "cancelled") else {
        return page(
            StatusCode::BAD_REQUEST,
            "Not from the app",
            "<p>This link doesn't come from the Fleetlayer app.</p>",
        );
    };
    let cancel_link = format!("<a class=\"btn btn-block\" href=\"{}\">Cancel</a>", esc(&cancel));
    let Some((session, _)) = vouching(&app, &headers, confirm_after(&f)).await else {
        if let Some(why) = held_note(&app, &headers).await {
            return page(
                StatusCode::FORBIDDEN,
                "Your passkey isn't approved yet",
                &format!("<p>{}</p>{cancel_link}", esc(&why)),
            );
        }
        let here =
            format!("/account/devices/add?body={}&sig={}&callback={}", enc(&f.body), enc(&f.sig), enc(&f.callback));
        let login = format!("/login?return={}", enc(&here));
        return page(
            StatusCode::OK,
            "Sign in to add your phone",
            &format!(
                "<p>Adding a phone as a reader needs your passkey, used now.</p>\
                 <a class=\"btn btn-primary btn-block\" href=\"{}\">Sign in with your passkey</a>{cancel_link}",
                esc(&login)
            ),
        );
    };
    let a = match check(&app, w, &f, &session).await {
        Ok(a) => a,
        Err(why) => {
            return page(
                StatusCode::FORBIDDEN,
                "This phone can't be added",
                &format!("<p>{}</p>{cancel_link}", esc(&why)),
            );
        }
    };
    let have = w.devices.of(&a.tenant, &a.person).await;
    let replaces = have.devices.get(&a.approver_key).map(|d| d.name.clone());
    if replaces.is_none() && have.devices.len() >= sk::MAX_DEVICES {
        return page(
            StatusCode::CONFLICT,
            "Too many devices",
            &format!(
                "<p>You have {} devices as readers already. Remove one on <a href=\"/account/devices\">your devices</a> first.</p>{cancel_link}",
                sk::MAX_DEVICES
            ),
        );
    }
    let note = match replaces {
        Some(old) => format!("<p>It replaces the key this phone added before (listed as {}).</p>", esc(&old)),
        None => String::new(),
    };
    page_with(
        StatusCode::OK,
        Some(Mark::Key),
        &format!("Add {} as a reader?", a.name),
        &format!(
            "<p>Your machines will seal summaries to this phone so only you can read them.</p>\
             <p>Key <code>{}</code>: check the app shows the same.</p>{note}\
             <button id=\"add\" class=\"btn btn-primary btn-block\">Add this phone</button>{cancel_link}\
             {MESSAGE_SLOT}\
             <script>document.getElementById('add').addEventListener('click', async e => {{\
               e.target.disabled = true;\
               const r = await fetch('/account/devices/add', {{method: 'POST', headers: {{'content-type': 'application/json'}},\
                 body: JSON.stringify({})}});\
               const j = await r.json().catch(() => ({{}}));\
               if (r.ok && j.redirect) {{ location.href = j.redirect; }}\
               else {{ e.target.disabled = false; showMessage('error', j.error || 'That didn\\'t work: try again.'); }}\
             }});</script>",
            esc(&fingerprint(&a.recipient)),
            script_json(&json!({"body": f.body, "sig": f.sig, "callback": f.callback})),
        ),
    )
}

/// `POST /account/devices/add` (JSON, from the page above): `{redirect}` back to the app.
pub async fn add(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    peer: crate::workload::Peer,
    Json(f): Json<AddForm>,
) -> Response {
    let Some(w) = &app.workload else { return off() };
    if !crate::passkeys::same_origin(&app, &headers) {
        return bad(StatusCode::FORBIDDEN, "not from this sign-in service's page");
    }
    let Some(done) = callback(w, &f.callback, "added") else {
        return bad(StatusCode::BAD_REQUEST, "not a callback the app uses");
    };
    let Some((session, _)) = vouching(&app, &headers, confirm_after(&f)).await else {
        return bad(StatusCode::UNAUTHORIZED, "sign in with your passkey again first");
    };
    let a = match check(&app, w, &f, &session).await {
        Ok(a) => a,
        Err(why) => return bad(StatusCode::FORBIDDEN, why),
    };
    if let Err(why) = w.devices.add(&a, now_ms()).await {
        return bad(StatusCode::CONFLICT, why);
    }
    // On her security channel too: her other devices and her email hear of it.
    let detail = format!("{} key {} ({})", a.name, fingerprint(&a.recipient), a.approver_key);
    app.control.event_from(&a.tenant, &a.person, "seal_key_added", None, &detail, &app.seen(&headers, peer)).await;
    tracing::info!(tenant = %a.tenant, person = %a.person, "a device was added as a reader");
    Json(json!({"redirect": done})).into_response()
}

/// `GET /account/devices`: the person's devices as readers in each of her fleets, and, for a fleet she's an admin of,
/// everyone's there; each with Remove.
pub async fn page_get(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let Some(w) = &app.workload else { return off() };
    let Some((session, _)) = app.session(&headers).await else {
        let login = format!("/login?return={}", enc("/account/devices"));
        return page(
            StatusCode::OK,
            "Sign in to see your devices",
            &format!("<a class=\"btn btn-primary btn-block\" href=\"{}\">Sign in with your passkey</a>", esc(&login)),
        );
    };
    let Ok(Some(me)) = app.control.person(&session.person).await else {
        return page(StatusCode::SERVICE_UNAVAILABLE, "Try again soon", "<p>Sign-in can't reach Fleetlayer now.</p>");
    };
    let people = w.devices.people.lock().await.clone();
    let mut body = String::new();
    for m in &me.tenants {
        let admin = administers(&app, &me, &m.tenant).is_ok();
        let rows: String = people
            .iter()
            .filter_map(|(k, p)| {
                let (t, person) = k.split_once('/')?;
                (t == m.tenant && (person == me.id || admin)).then_some((person, p))
            })
            .flat_map(|(person, p)| p.devices.iter().map(move |(kid, d)| (person, kid, d)))
            .map(|(person, kid, d)| {
                let whose = if person == me.id { String::new() } else { format!(" ({})", esc(person)) };
                let item = json!({"tenant": m.tenant, "person": person, "approverKey": kid}).to_string();
                format!(
                    "<li><strong>{}</strong>{whose} <code>{}</code> \
                     <button class=\"btn\" data-remove=\"{}\">Remove</button></li>",
                    esc(&d.name),
                    esc(&fingerprint(&d.recipient)),
                    esc(&item)
                )
            })
            .collect();
        if me.tenants.len() > 1 {
            body.push_str(&format!("<h2>{}</h2>", esc(&m.name)));
        }
        if rows.is_empty() {
            body.push_str(
                "<p>No phones read what your machines seal for you here. Add one from the Fleetlayer app.</p>",
            );
        } else {
            body.push_str(&format!("<ul>{rows}</ul>"));
        }
    }
    page(
        StatusCode::OK,
        "Devices that read your summaries",
        &format!(
            "<p>Your machines seal summaries to these phones, so only you can read them there.</p>{body}\
             {MESSAGE_SLOT}\
             <script>document.querySelectorAll('[data-remove]').forEach(b => b.addEventListener('click', async () => {{\
               b.disabled = true;\
               const r = await fetch('/account/devices/remove', {{method: 'POST', headers: {{'content-type': 'application/json'}},\
                 body: b.dataset.remove}});\
               const j = await r.json().catch(() => ({{}}));\
               if (r.ok) {{ b.closest('li').remove(); showMessage('success', 'Removed: your machines stop sealing summaries to that phone.'); }}\
               else if (r.status === 401) {{ location.href = '/login?return=%2Faccount%2Fdevices'; }}\
               else {{ b.disabled = false; showMessage('error', j.error || 'That didn\\'t work: try again.'); }}\
             }}));</script>"
        ),
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveBody {
    tenant: String,
    person: String,
    approver_key: String,
}

/// `POST /account/devices/remove {tenant, person, approverKey}`: her own, or anyone's in a fleet she's an admin of,
/// with her passkey used in the last ten minutes.
pub async fn remove(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    peer: crate::workload::Peer,
    Json(b): Json<RemoveBody>,
) -> Response {
    let Some(w) = &app.workload else { return off() };
    if !crate::passkeys::same_origin(&app, &headers) {
        return bad(StatusCode::FORBIDDEN, "not from this sign-in service's page");
    }
    let Some((session, _)) = vouching(&app, &headers, 0).await else {
        if let Some(why) = held_note(&app, &headers).await {
            return bad(StatusCode::FORBIDDEN, why);
        }
        return bad(StatusCode::UNAUTHORIZED, "sign in with your passkey again first");
    };
    let me = match app.control.person(&session.person).await {
        Ok(Some(p)) => p,
        _ => return bad(StatusCode::SERVICE_UNAVAILABLE, "sign-in can't reach Fleetlayer now"),
    };
    let own = b.person == me.id && me.tenants.iter().any(|m| m.tenant == b.tenant);
    if !own && let Err(why) = administers(&app, &me, &b.tenant) {
        return bad(StatusCode::FORBIDDEN, why);
    }
    match w.devices.remove(&b.tenant, &b.person, &b.approver_key).await {
        Ok(Some(gone)) => {
            let by = if own { String::new() } else { format!(", by {}", me.id) };
            let detail = format!("{} key {} ({}){by}", gone.name, fingerprint(&gone.recipient), b.approver_key);
            // Recorded as hers, so she hears of it however it went.
            app.control
                .event_from(&b.tenant, &b.person, "seal_key_removed", None, &detail, &app.seen(&headers, peer))
                .await;
            Json(json!({"removed": true})).into_response()
        }
        Ok(None) => bad(StatusCode::NOT_FOUND, "no such device"),
        Err(why) => bad(StatusCode::INTERNAL_SERVER_ERROR, why),
    }
}

/// `POST /workload/devices` (a signed form, purpose `devices`, `aud` a person's ID): her devices, for a node of hers
/// only (its owner, as an admin confirmed it here). 403 for anything else, the same for a key that isn't confirmed
/// here, so the answer says nothing of whose machines are whose. A device whose approver key no longer counts (removed
/// at the control plane, its person gone from the fleet) is dropped first.
pub async fn query(State(app): State<Arc<App>>, Form(f): Form<Signed>) -> Response {
    let forbidden = || bad(StatusCode::FORBIDDEN, "not answered for this node");
    let Some(w) = &app.workload else { return forbidden() };
    let (req, me) = match asker(w, &f, "devices").await {
        Ok(a) => a,
        Err((StatusCode::BAD_REQUEST, why)) => return bad(StatusCode::BAD_REQUEST, why),
        Err(_) => return forbidden(),
    };
    let person = req.aud;
    if !person.starts_with("p_") || me.owner.as_deref() != Some(person.as_str()) {
        return forbidden();
    }
    let have = w.devices.of(&me.tenant, &person).await;
    for kid in have.devices.keys() {
        match current_pin(&app, w, kid).await {
            Ok(Some(p)) if p.tenant == me.tenant && p.person == person => {}
            // Not counted now but still pinned (not active yet, an odd answer, her membership unclear): no answer
            // for now, never a set without her phone that a node would take as the newest.
            Ok(None) if w.approvers.lock().await.contains_key(kid) => {
                return bad(StatusCode::SERVICE_UNAVAILABLE, "a device's approver key can't be checked now");
            }
            // Unpinned for good (the control plane said it was removed), or pinned for someone else.
            Ok(_) => {
                if let Ok(Some(gone)) = w.devices.remove(&me.tenant, &person, kid).await {
                    let detail = format!(
                        "{} key {} ({kid}): its approver key no longer counts",
                        gone.name,
                        fingerprint(&gone.recipient)
                    );
                    app.control.event(&me.tenant, &person, "seal_key_removed", None, &detail).await;
                }
            }
            Err(why) => return bad(StatusCode::SERVICE_UNAVAILABLE, why),
        }
    }
    let now = w.devices.of(&me.tenant, &person).await;
    let answer = SealDevices {
        owner: person,
        version: now.version,
        devices: now
            .devices
            .into_values()
            .map(|d| SealDevice { recipient: d.recipient, name: d.name, at: d.at })
            .collect(),
    };
    Json(answer).into_response()
}
