//! The put form (sc-10117, option C): a person puts a secret on one of her machines from a browser, signed with her
//! passkey. The dashboard links here. The page seals the put in the browser to the machine's keys as the machine bound
//! them here (`/workload/node_keys`, signed with its pinned workload key: never the control plane's copy), with typage
//! (`web/age.js`, built by `age/build.mjs`, pinned in the page by its hash). Her passkey signs it through WebAuthn, its
//! challenge the SHA-256 of the put domain and the put's body; this service relays the sealed copy to the control
//! plane (`/v1/signin/secrets/put`, its own token), which hands it to the machine. The machine opens it and checks the
//! assertion with her passkey's public key as this service serves it (`GET /workload/passkeys/<tenant>/<id>`), for her,
//! in its fleet, and that she owns it or its node.yaml lists her.
//!
//! Whoever serves this page could read the value as it's typed: this service is trusted with that, as it is with every
//! passkey and approver key it serves. The control plane sees the secret's name, the machine and who put it, never the
//! value.

use base64::Engine as _;
use fleetlayer_protocol::link::{self as l, PasskeyKey, SecretPut};
use fleetlayer_web::MESSAGE_SLOT;
use sha2::Digest as _;
use webauthn_rs::prelude::{COSEAlgorithm, COSEKeyType, ECDSACurve, EDDSACurve};

use super::*;
use crate::web::page_with_own_scripts;

/// The put form's sealing: typage, bundled.
pub(crate) const AGE_JS: &str = include_str!("../../web/age.js");

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// `age.js`'s subresource integrity: the page loads it only if it's these bytes.
pub(crate) fn age_integrity() -> String {
    format!("sha384-{}", base64::engine::general_purpose::STANDARD.encode(sha2::Sha384::digest(AGE_JS.as_bytes())))
}

/// `GET /account/secrets/age.js`.
pub async fn age_js() -> Response {
    (
        [
            (axum::http::header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (axum::http::header::CACHE_CONTROL, "no-cache"),
            (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        AGE_JS,
    )
        .into_response()
}

/// A passkey's algorithm, its public key and, for RS256, its exponent.
pub(crate) type PublicKey = (&'static str, Vec<u8>, Option<Vec<u8>>);

/// A passkey's public key as nodes check it, from webauthn-rs's COSE key: ES256 (the uncompressed P-256 point), EdDSA
/// (the Ed25519 key) or RS256 (modulus and exponent). None for anything else.
pub(crate) fn public_key(p: &webauthn_rs::prelude::Passkey) -> Option<PublicKey> {
    let k = p.get_public_key();
    match (&k.type_, &k.key) {
        (COSEAlgorithm::ES256, COSEKeyType::EC_EC2(ec)) if ec.curve == ECDSACurve::SECP256R1 => {
            let mut point = vec![4];
            point.extend_from_slice(&ec.x);
            point.extend_from_slice(&ec.y);
            (point.len() == 65).then_some(("ES256", point, None))
        }
        (COSEAlgorithm::EDDSA, COSEKeyType::EC_OKP(okp)) if okp.curve == EDDSACurve::ED25519 => {
            (okp.x.len() == 32).then(|| ("EdDSA", okp.x.to_vec(), None))
        }
        (COSEAlgorithm::RS256, COSEKeyType::RSA(rsa)) => Some(("RS256", rsa.n.to_vec(), Some(rsa.e.to_vec()))),
        _ => None,
    }
}

fn id_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `GET /workload/passkeys/<tenant>/<id>` ([`PasskeyKey`]): the passkey `id` (`passkeys::id_of`), for a node of
/// `tenant` to check a put signed with it. Only a passkey that counts here (its person's alone, and not held) of a
/// member of that tenant, as the control plane says now; anything else is the same 404. A 503 only while the control
/// plane can't be asked (which tells a caller that knows a credential ID it's one here: credential IDs aren't secret,
/// browsers are handed them to sign in). A node asks for each put and keeps nothing, so a removed passkey stops
/// counting at once, and someone who left as soon as the control plane says so. At most 60 a minute from one address.
pub async fn passkey_key(
    State(app): State<Arc<App>>,
    peer: Peer,
    headers: HeaderMap,
    Path((tenant, id)): Path<(String, String)>,
) -> Response {
    let none = || bad(StatusCode::NOT_FOUND, "no such passkey here");
    let Some(w) = &app.workload else { return off() };
    let from = source(&headers, peer.0, w.trusted_proxies);
    if !w.passkeys_asked.lock().await.allow(now_ms(), &[(from, 60)], 600) {
        return bad(StatusCode::TOO_MANY_REQUESTS, "too many passkeys asked for: try again in a minute");
    }
    if !id_ok(&tenant) || id.len() != 64 || !id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return none();
    }
    let found = {
        let people = app.store.people.lock().await;
        people
            .people
            .iter()
            .find_map(|(person, c)| {
                c.passkeys
                    .iter()
                    .find(|k| crate::passkeys::id_of(&k.passkey) == id)
                    .map(|k| (person.clone(), k.passkey.clone()))
            })
            .filter(|(person, _)| people.vouches(&app.store.dir, person, Some(&id)))
    };
    let Some((person, passkey)) = found else { return none() };
    match app.control.person(&person).await {
        Ok(Some(p)) if p.tenants.iter().any(|m| m.tenant == tenant) => {}
        Ok(_) => return none(),
        Err(e) => {
            tracing::warn!("a passkey's person can't be checked with the control plane: {e:#}");
            return bad(StatusCode::SERVICE_UNAVAILABLE, "the control plane can't be asked now: try again shortly");
        }
    }
    let Some((alg, key, e)) = public_key(&passkey) else { return none() };
    Json(PasskeyKey {
        passkey: id,
        tenant,
        person,
        rp_id: app.settings.passkey_domain.clone(),
        alg: alg.into(),
        key: B64.encode(key),
        e: e.map(|e| B64.encode(e)),
    })
    .into_response()
}

/// A machine a put can go to: its name and the two keys it bound here.
struct Target {
    node: String,
    x25519: String,
    pq: String,
    /// Its owner as an admin confirmed it here (`p_…`, `team:<name>`, `tenant`), or nobody's.
    owner: Option<String>,
}

impl Workload {
    /// The machines of `tenant` with a current binding here, `node` alone when given, else those `person` owns.
    async fn put_targets(&self, tenant: &str, person: &str, node: Option<&str>) -> Vec<Target> {
        let pins = self.pins.lock().await;
        let mut out: Vec<Target> = pins
            .keys
            .iter()
            .filter(|(_, p)| p.tenant == tenant && node.map_or(p.owner.as_deref() == Some(person), |n| p.node == n))
            .filter_map(|(kid, p)| {
                let b = wl::read_binding(&pins.bindings.get(kid)?.binding).ok()?;
                (b.node == p.node && b.tenant == p.tenant).then(|| Target {
                    node: p.node.clone(),
                    x25519: b.x25519,
                    pq: b.pq,
                    owner: p.owner.clone(),
                })
            })
            .collect();
        out.sort_by(|a, b| a.node.cmp(&b.node));
        out
    }
}

#[derive(Deserialize)]
pub struct PageQuery {
    tenant: Option<String>,
    node: Option<String>,
}

/// The passkeys of `person` that count here (not held), as WebAuthn credential IDs, for the browser to ask for one.
async fn credentials(app: &App, person: &str) -> Vec<String> {
    let people = app.store.people.lock().await;
    people
        .people
        .get(person)
        .map(|c| {
            c.passkeys
                .iter()
                .filter(|k| people.vouches(&app.store.dir, person, Some(&crate::passkeys::id_of(&k.passkey))))
                .map(|k| B64.encode(AsRef::<[u8]>::as_ref(k.passkey.cred_id())))
                .collect()
        })
        .unwrap_or_default()
}

/// `GET /account/secrets?tenant=&node=`: the form, for one machine or the ones she owns.
pub async fn page_get(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<PageQuery>) -> Response {
    let Some(w) = &app.workload else { return off() };
    let Some((person, _, own, _)) = crate::passkeys::signed_in(&app, &headers).await else {
        let mut here = "/account/secrets".to_string();
        let parts: Vec<String> = [("tenant", &q.tenant), ("node", &q.node)]
            .iter()
            .filter_map(|(k, v)| v.as_ref().map(|v| format!("{k}={}", enc(v))))
            .collect();
        if !parts.is_empty() {
            here = format!("{here}?{}", parts.join("&"));
        }
        return axum::response::Redirect::to(&format!("/login?return={}", enc(&here))).into_response();
    };
    let refuse = |why: &str| page(StatusCode::FORBIDDEN, "You can't put secrets here", &format!("<p>{}</p>", esc(why)));
    if !own {
        return refuse("you signed in through another provider: sign in with your passkey to put a secret");
    }
    let creds = credentials(&app, &person).await;
    if creds.is_empty() {
        return refuse(crate::passkeys::HELD_WORDS);
    }
    let me = match app.control.person(&person).await {
        Ok(Some(p)) => p,
        Ok(None) => return refuse("you aren't a member of any fleet here"),
        Err(_) => {
            return page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Try again shortly",
                "<p>The control plane can't be asked now.</p>",
            );
        }
    };
    let tenants: Vec<&crate::control::Membership> =
        me.tenants.iter().filter(|m| q.tenant.as_deref().is_none_or(|t| t == m.tenant || t == m.slug)).collect();
    let mut nodes = serde_json::Map::new();
    let mut options = String::new();
    let mut not_hers = None;
    for m in &tenants {
        for t in w.put_targets(&m.tenant, &person, q.node.as_deref()).await {
            if t.owner.as_deref() != Some(person.as_str()) {
                not_hers = Some(t.owner.clone());
            }
            let key = format!("{}/{}", m.tenant, t.node);
            let label = if tenants.len() > 1 { format!("{} ({})", t.node, m.name) } else { t.node.clone() };
            options.push_str(&format!("<option value=\"{}\">{}</option>", esc(&key), esc(&label)));
            nodes.insert(key, json!({"tenant": m.tenant, "node": t.node, "x25519": t.x25519, "pq": t.pq}));
        }
    }
    if nodes.is_empty() {
        let why = match &q.node {
            Some(n) => format!(
                "{n} isn't enrolled with this sign-in service in your fleet, so its keys can't be checked here: enrol it \
                 (identity: in its node.yaml) and ask an admin to confirm it"
            ),
            None => "none of your machines is enrolled with this sign-in service yet: enrol one (identity: in its \
                     node.yaml) and ask an admin to confirm it with you as its owner"
                .to_string(),
        };
        return page(StatusCode::OK, "No machine to put a secret on", &format!("<p>{}</p>", esc(&why)));
    }
    // A link can name anyone's machine: one that isn't hers says so plainly, with whose it is.
    let warning = match not_hers {
        None => String::new(),
        Some(owner) => {
            let whose = match owner.as_deref() {
                None => "nobody's (its owner isn't recorded here)".to_string(),
                Some(o) if o.starts_with("p_") => match app.control.person(o).await {
                    Ok(Some(p)) => format!("{}'s", p.display_name),
                    _ => format!("{o}'s"),
                },
                Some(o) => format!("{o}'s"),
            };
            format!(
                "<div class=\"notice is-bad\" role=\"alert\"><p><strong>This machine isn't yours: it's {}.</strong> \
                 Whoever owns it can read what you put on it. Put a secret here only if you meant to.</p></div>",
                esc(&whose)
            )
        }
    };
    let config = json!({"person": person, "rpId": app.settings.passkey_domain, "credentials": creds,
                        "nodes": nodes, "kind": l::SecretPlain::KIND});
    let only = nodes.len() == 1;
    let target = if only {
        format!(
            "<p>On <strong>{}</strong>.</p><input type=\"hidden\" id=\"target\" value=\"{}\">",
            esc(nodes.values().next().and_then(|v| v["node"].as_str()).unwrap_or_default()),
            esc(nodes.keys().next().map(String::as_str).unwrap_or_default())
        )
    } else {
        format!(
            "<label for=\"target\">Machine</label><select id=\"target\" class=\"input\">{options}</select>{}",
            *fleetlayer_web::SELECT_SCRIPT
        )
    };
    page_with_own_scripts(
        StatusCode::OK,
        Some(Mark::Key),
        "Put a secret",
        &format!(
            "{warning}{target}\
             <form id=\"put\" autocomplete=\"off\">\
             <label for=\"name\">Name</label>\
             <input id=\"name\" class=\"input\" required maxlength=\"64\" pattern=\"[A-Za-z0-9][A-Za-z0-9._\\-]*\" placeholder=\"openai\">\
             <label for=\"value\">Value</label>\
             <div class=\"row\"><input id=\"value\" class=\"input\" type=\"password\" required autocomplete=\"off\" spellcheck=\"false\">\
             <button type=\"button\" id=\"show\" class=\"btn\">Show</button></div>\
             <label for=\"env\">As the environment variable (optional)</label>\
             <input id=\"env\" class=\"input\" maxlength=\"64\" pattern=\"[A-Z][A-Z0-9_]+\" placeholder=\"OPENAI_API_KEY\">\
             <label for=\"file\">Or as a file (optional)</label>\
             <input id=\"file\" class=\"input\" maxlength=\"64\" pattern=\"[A-Za-z0-9][A-Za-z0-9._\\-]*\">\
             <button id=\"go\" class=\"btn btn-primary btn-block\">Seal it and sign with your passkey</button>\
             </form>\
             <p class=\"muted\">It's sealed here in your browser to that machine's own keys: the control plane passes it on \
             without being able to read it. Your passkey's prompt names only this site, so check the machine and the name \
             above before you use it.</p>\
             {MESSAGE_SLOT}{done}\
             <script type=\"application/json\" id=\"put-config\">{config}</script>\
             <script src=\"/account/secrets/age.js\" integrity=\"{integrity}\"></script>\
             <script>{PUT_JS}</script>",
            config = crate::workload::devices::script_json(&config),
            integrity = age_integrity(),
            done = crate::web::done_script(),
        ),
    )
}

/// The form's script: builds the put, has her passkey sign it, seals it, sends the sealed copy, forgets the value.
const PUT_JS: &str = r#"
(() => {
  const cfg = JSON.parse(document.getElementById('put-config').textContent);
  const $ = id => document.getElementById(id);
  const say = (kind, t) => showMessage(kind, t);
  const b2u = b => btoa(String.fromCharCode(...new Uint8Array(b))).replace(/\+/g,'-').replace(/\//g,'_').replace(/=+$/,'');
  const u2b = s => Uint8Array.from(atob(s.replace(/-/g,'+').replace(/_/g,'/') + '==='.slice((s.length+3)%4)), c => c.charCodeAt(0));
  const hex = b => Array.from(new Uint8Array(b), x => x.toString(16).padStart(2, '0')).join('');
  const DOMAIN = new TextEncoder().encode('fleetlayer-secret-put/passkey/1\0');
  $('show').addEventListener('click', () => {
    const v = $('value');
    v.type = v.type === 'password' ? 'text' : 'password';
    $('show').textContent = v.type === 'password' ? 'Show' : 'Hide';
  });
  $('put').addEventListener('submit', async e => {
    e.preventDefault();
    const go = $('go');
    go.disabled = true;
    say('info', '');
    const t = cfg.nodes[$('target').value];
    const plain = {kind: cfg.kind, action: 'put', target: t.node, name: $('name').value.trim(), signer: 'person:' + cfg.person,
      value: $('value').value, at: Date.now(), nonce: b2u(crypto.getRandomValues(new Uint8Array(16))), tenant: t.tenant};
    const env = $('env').value.trim(), file = $('file').value.trim();
    if (env) plain.env = env;
    if (file) plain.file = file;
    let body = JSON.stringify(plain);
    plain.value = '';
    try {
      const bodyBytes = new TextEncoder().encode(body);
      const msg = new Uint8Array(DOMAIN.length + bodyBytes.length);
      msg.set(DOMAIN);
      msg.set(bodyBytes, DOMAIN.length);
      const challenge = await crypto.subtle.digest('SHA-256', msg);
      const cred = await navigator.credentials.get({publicKey: {challenge, rpId: cfg.rpId, userVerification: 'required',
        timeout: 120000, allowCredentials: cfg.credentials.map(id => ({type: 'public-key', id: u2b(id)}))}});
      const r = cred.response;
      const signed = {body, sig: '', passkey: {person: cfg.person, passkey: hex(await crypto.subtle.digest('SHA-256', cred.rawId)),
        authenticatorData: b2u(r.authenticatorData), clientDataJSON: b2u(r.clientDataJSON), signature: b2u(r.signature)}};
      const plainBytes = new TextEncoder().encode(JSON.stringify(signed));
      body = '';
      signed.body = '';
      bodyBytes.fill(0);
      msg.fill(0);
      const sealed = await globalThis.fleetlayerSeal(t.x25519, t.pq, plainBytes);
      plainBytes.fill(0);
      $('value').value = '';
      const res = await fetch('/account/secrets/put', {method: 'POST', headers: {'content-type': 'application/json'},
        body: JSON.stringify({tenant: t.tenant, put: {target: t.node, name: plain.name, action: 'put', sealed}})});
      const j = await res.json().catch(() => ({}));
      // Done only when the machine's receipt (a hash of the nonce sealed inside, which only it could read) says so:
      // never on the control plane's word alone.
      const want = hex(await crypto.subtle.digest('SHA-256', new TextEncoder().encode('fleetlayer-secret-put-receipt/1\0' + plain.nonce)));
      if (j.ok && j.receipt === want) {
        // Done: the form goes (sc-12723), and the value with it.
        showDone('Secret put', `${plain.name} is on ${t.node} now. It reached the machine, which confirmed it.`,
          {href: location.pathname + location.search, label: 'Put another'});
        return;
      }
      else if (j.ok) say('warning', `${t.node} didn't confirm it: it may not have arrived. Put it again.`);
      else say('error', j.error || "That didn't work: try again.");
    } catch (err) {
      say('error', err && err.name === 'NotAllowedError' ? 'The passkey was cancelled, so nothing was sent.' : "That didn't work: try again.");
    } finally {
      body = '';
      if ($('value')) $('value').value = '';
      go.disabled = false;
    }
  });
})();
"#;

/// What the form sends: the tenant and the sealed put.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutBody {
    tenant: String,
    put: SecretPut,
}

/// `POST /account/secrets/put`: the form's sealed put, from this site's own page, relayed for the signed-in person
/// (signed in with her passkey here). Answers what the machine said.
pub async fn post(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<PutBody>) -> Response {
    if app.workload.is_none() {
        return off();
    }
    if !crate::passkeys::same_origin(&app, &headers) {
        return bad(StatusCode::FORBIDDEN, "this comes only from this site's own page");
    }
    let Some((person, _, true, _)) = crate::passkeys::signed_in(&app, &headers).await else {
        return bad(StatusCode::UNAUTHORIZED, "sign in with your passkey first");
    };
    if !id_ok(&b.tenant) || b.put.action != l::PutAction::Put {
        return bad(StatusCode::BAD_REQUEST, "a put to a tenant by its ID");
    }
    match app.control.secret_put(&b.tenant, &person, &b.put).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => {
            tracing::warn!("a put from the form couldn't be relayed: {e:#}");
            Json(json!({"ok": false, "error": "the control plane can't take it now: try again shortly"}))
                .into_response()
        }
    }
}
