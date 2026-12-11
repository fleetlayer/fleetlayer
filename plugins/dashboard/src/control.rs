//! The control plane, as the dashboard reaches it: its HTTP API with the dashboard's own token (`docs/dashboard.md`).
//! Nothing here reads the control plane's database or a node directly, so a hosted control plane and a self-hosted
//! one look the same.

use std::time::Duration;

use serde_json::{Value, json};

pub struct Control {
    down: Down,
    base: String,
    token: String,
    http: reqwest::Client,
}

/// Why a call failed, in words for the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failed {
    /// The control plane turned the request down (400, 409, 422, 429): what it asked isn't allowed now.
    Refused(String),
    /// The token isn't accepted (401) or doesn't allow it (403): answered by the control plane itself, as Fleetlayer's
    /// own deploys put nothing in front of it that answers these (an access proxy that did, while the plane was down,
    /// would read as a refusal too). Waiting won't fix it, so the health check reports it at once (sc-11879).
    Unauthorized(String),
    /// Not there (404): a request already decided, or a path the control plane doesn't have.
    Missing(String),
    /// Couldn't reach it, or it failed.
    Down(String),
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failed::Refused(m) | Failed::Unauthorized(m) | Failed::Missing(m) | Failed::Down(m) => f.write_str(m),
        }
    }
}

/// What an error answer says: the `message` of a JSON error (`{code, message}`, as the control plane's API answers a
/// refusal), else its text.
fn words(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v["message"].as_str().map(str::to_string))
        .unwrap_or_else(|| body.trim().to_string())
}

/// When the control plane was first seen unreachable, shared by every request: once it has been down longer than
/// [`RIDE_OUT`], requests try once and fail at once, instead of each waiting out an outage on its own (sc-9709).
#[derive(Debug, Default)]
struct Down(std::sync::Mutex<Option<std::time::Instant>>);

impl Down {
    fn saw(&self, r: &Result<reqwest::Response, reqwest::Error>) {
        let unreachable = match r {
            Err(e) => e.is_connect() || e.is_timeout(),
            Ok(resp) => matches!(resp.status().as_u16(), 502..=504),
        };
        let mut since = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match (unreachable, *since) {
            (true, None) => *since = Some(std::time::Instant::now()),
            (false, _) => *since = None,
            _ => {}
        }
    }

    /// A request waited the whole ride-out and still got no answer: it's down for longer than a restart.
    fn gave_up(&self) {
        let long_ago = std::time::Instant::now().checked_sub(RIDE_OUT + Duration::from_secs(1));
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = long_ago;
    }

    fn longer_than_a_restart(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|t| t.elapsed() > RIDE_OUT)
    }
}

/// One attempt's time limit: the client's 10 s, cut to what's left of `limit` (at least 2 s), so the whole wait stays
/// near `limit`.
fn attempt_limit(started: std::time::Instant, limit: Duration) -> Duration {
    limit.saturating_sub(started.elapsed()).clamp(Duration::from_secs(2), Duration::from_secs(10))
}

/// How long a request waits for a control plane that can't be reached (a deploy restarting it) before the page says so
/// (sc-9709).
#[cfg(not(test))]
const RIDE_OUT: Duration = Duration::from_secs(20);
#[cfg(test)]
const RIDE_OUT: Duration = Duration::from_secs(6);

/// Send `req`, trying again for up to [`RIDE_OUT`] while the control plane can't be reached: any request that couldn't
/// connect (it never arrived), and a GET also when its connection broke or a proxy in front answered 502, 503 or 504
/// (a GET changes nothing, so sending it twice is harmless). A real answer is never tried again.
async fn ride_out(req: reqwest::RequestBuilder, path: &str, down: &Down) -> Result<reqwest::Response, reqwest::Error> {
    let started = std::time::Instant::now();
    let mut wait = Duration::from_millis(250);
    let mut tries = 0;
    // Down for longer than a restart already: one try, so a page doesn't wait for what others have waited out.
    let limit = if down.longer_than_a_restart() { Duration::ZERO } else { RIDE_OUT };
    loop {
        tries += 1;
        let Some(this) = req.try_clone() else { return req.send().await };
        let get = this.try_clone().and_then(|b| b.build().ok()).is_some_and(|r| r.method() == reqwest::Method::GET);
        let r = this.timeout(attempt_limit(started, limit)).send().await;
        down.saw(&r);
        let again = match &r {
            Err(e) => e.is_connect() || (get && !e.is_timeout() && (e.is_request() || e.is_body())),
            Ok(resp) => get && matches!(resp.status().as_u16(), 502..=504),
        };
        if !again {
            return r;
        }
        if started.elapsed() + wait > limit {
            if limit > Duration::ZERO {
                down.gave_up();
            }
            return r;
        }
        tracing::info!("{path}: the control plane can't be reached (try {tries}), waiting");
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(2));
    }
}

impl Control {
    pub fn new(base: &str, token: &str) -> anyhow::Result<Control> {
        let base = base.trim_end_matches('/').to_string();
        anyhow::ensure!(
            base.starts_with("https://") || base.starts_with("http://"),
            "control.url should start with https:// (or http:// on a private network)"
        );
        Ok(Control {
            base,
            token: token.trim().to_string(),
            http: reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?,
            down: Down::default(),
        })
    }

    async fn send(&self, req: reqwest::RequestBuilder, path: &str) -> Result<Value, Failed> {
        self.send_coded(req, path).await.map_err(|(f, _)| f)
    }

    /// [`Control::send`], keeping a refusal's error code (`error` in its JSON) beside it.
    async fn send_coded(&self, req: reqwest::RequestBuilder, path: &str) -> Result<Value, (Failed, Option<String>)> {
        let r = ride_out(req.bearer_auth(&self.token), path, &self.down)
            .await
            .map_err(|e| (Failed::Down(format!("the control plane can't be reached ({})", e.without_url())), None))?;
        let status = r.status();
        let body = r.text().await.unwrap_or_default();
        let code = serde_json::from_str::<Value>(&body).ok().and_then(|v| v["error"].as_str().map(str::to_string));
        Self::answer(status, &body, path).map_err(|f| (f, code))
    }

    /// What an answer means: its JSON, or why it failed.
    fn answer(status: reqwest::StatusCode, body: &str, path: &str) -> Result<Value, Failed> {
        match status.as_u16() {
            200..=299 => serde_json::from_str(body).map_err(|e| Failed::Down(format!("{path}: {e}"))),
            // A refusal in the control plane's own words: its JSON error's message, or the plain text it sent.
            401 | 403 => Err(Failed::Unauthorized(words(body))),
            400 | 409 | 422 | 429 => Err(Failed::Refused(words(body))),
            404 => Err(Failed::Missing(if body.trim().is_empty() {
                format!("{path} isn't there")
            } else {
                body.trim().into()
            })),
            // The node's words, not its JSON (a say that timed out: "didn't answer within 35s").
            _ => Err(Failed::Down(format!("{path} answered {status}: {}", words(body)))),
        }
    }

    pub async fn get(&self, path: &str) -> Result<Value, Failed> {
        self.send(self.http.get(format!("{}{path}", self.base)), path).await
    }

    /// What the dashboard's token is (`GET /v1/token`): its scope (`admin`, `delegate`, `read`...) and its tenant's ID
    /// and slug.
    pub async fn token(&self) -> Result<crate::web::TokenInfo, Failed> {
        let v = self.get("/v1/token").await?;
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Ok(crate::web::TokenInfo { scope: s("scope"), tenant: s("tenant"), slug: s("tenantSlug") })
    }

    /// With a delegate token, the control plane acts as this person (their ID) and records it as theirs.
    fn as_person(req: reqwest::RequestBuilder, person: Option<&str>) -> reqwest::RequestBuilder {
        match person {
            Some(p) => req.header("fleetlayer-person", p),
            None => req,
        }
    }

    /// `GET <path>` as `person` (the people and policy pages: the control plane checks they may).
    pub async fn get_for(&self, path: &str, person: Option<&str>) -> Result<Value, Failed> {
        self.send(Self::as_person(self.http.get(format!("{}{path}", self.base)), person), path).await
    }

    /// A long-poll `GET <path>` as `person`, waiting up to `limit` for its answer: tried once (the caller's loop
    /// tries again), and kept out of the ride-out's count of outages.
    pub async fn wait_for(&self, path: &str, person: Option<&str>, limit: Duration) -> Result<Value, Failed> {
        let req = Self::as_person(self.http.get(format!("{}{path}", self.base)), person).timeout(limit);
        let r = req
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| Failed::Down(format!("the control plane can't be reached ({})", e.without_url())))?;
        let status = r.status();
        let body = r.text().await.unwrap_or_default();
        match status.as_u16() {
            200..=299 => serde_json::from_str(&body).map_err(|e| Failed::Down(format!("{path}: {e}"))),
            400..=499 => Err(Failed::Refused(words(&body))),
            _ => Err(Failed::Down(format!("{path} answered {status}"))),
        }
    }

    /// `DELETE <path>`, as `person`.
    pub async fn delete_for(&self, path: &str, person: Option<&str>) -> Result<Value, Failed> {
        self.send(Self::as_person(self.http.delete(format!("{}{path}", self.base)), person), path).await
    }

    /// `PUT <path>` with a JSON body, as `person`.
    pub async fn put_for(&self, path: &str, body: &Value, person: Option<&str>) -> Result<Value, Failed> {
        let req = self.http.put(format!("{}{path}", self.base)).json(body);
        self.send(Self::as_person(req, person), path).await
    }

    /// `POST <path>` with a JSON body, as `person`.
    pub async fn post_for(&self, path: &str, body: &Value, person: Option<&str>) -> Result<Value, Failed> {
        let req = self.http.post(format!("{}{path}", self.base)).json(body);
        self.send(Self::as_person(req, person), path).await
    }

    /// [`Control::post_for`], keeping a refusal's error code beside it (a follow-up refused as `ended`).
    pub async fn post_coded_for(
        &self,
        path: &str,
        body: &Value,
        person: Option<&str>,
    ) -> Result<Value, (Failed, Option<String>)> {
        let req = self.http.post(format!("{}{path}", self.base)).json(body);
        self.send_coded(Self::as_person(req, person), path).await
    }

    /// `POST <path>` with a JSON body, as `person` in their sign-in session `sid` (`Fleetlayer-Sid`): for the changes
    /// that need a passkey used in that same session (changes to people, chat shares). `sid` comes only from the ID
    /// token the dashboard verified when they signed in, never from the browser.
    pub async fn post_in_session(
        &self,
        path: &str,
        body: &Value,
        person: Option<&str>,
        sid: Option<&str>,
    ) -> Result<Value, Failed> {
        let mut req = Self::as_person(self.http.post(format!("{}{path}", self.base)).json(body), person);
        if let (Some(_), Some(sid)) = (person, sid) {
            req = req.header("fleetlayer-sid", sid);
        }
        self.send(req, path).await
    }

    /// `POST /v1/approvals/<id>` `{approve}`, as `person` when the token is a delegate token.
    pub async fn decide(&self, id: &str, approve: bool, person: Option<&str>) -> Result<Value, Failed> {
        let path = format!("/v1/approvals/{}", enc(id));
        let req = self.http.post(format!("{}{path}", self.base)).json(&json!({"approve": approve}));
        self.send(Self::as_person(req, person), &path).await
    }

    /// `POST /v1/approvals/<id>/revoke`, as `person` when the token is a delegate token (sc-10504).
    pub async fn revoke(&self, id: &str, person: Option<&str>) -> Result<Value, Failed> {
        let path = format!("/v1/approvals/{}/revoke", enc(id));
        self.send(Self::as_person(self.http.post(format!("{}{path}", self.base)), person), &path).await
    }

    /// `DELETE /v1/windows/<role>`, as `person` when the token is a delegate token.
    pub async fn close_window(&self, role: &str, person: Option<&str>) -> Result<Value, Failed> {
        let path = format!("/v1/windows/{}", enc(role));
        self.send(Self::as_person(self.http.delete(format!("{}{path}", self.base)), person), &path).await
    }
}

/// One path segment, percent-encoded.
fn enc(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

#[cfg(test)]
mod tests {
    #[test]
    fn path_segments_are_encoded() {
        assert_eq!(super::enc("a b/c"), "a%20b%2Fc");
        assert_eq!(super::enc("ops-admin_1"), "ops-admin_1");
    }

    /// A control plane restarting for 3 seconds: the dashboard's read waits for it instead of showing "Try again
    /// soon"; a POST that might have arrived isn't sent twice (sc-9709).
    #[tokio::test]
    async fn a_read_waits_out_a_control_plane_restart() {
        use super::*;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        // The port stays this test's while the control plane is "down": bound but not listening refuses connections,
        // as a stopped one does, and no other test can take the port in the meantime (freeing it and binding again
        // later lost it now and then on a busy build host).
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = socket.local_addr().unwrap();
        let posts = Arc::new(AtomicUsize::new(0));
        let p = posts.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let router = axum::Router::new().route(
                "/v1/fleet",
                axum::routing::get(|| async { axum::Json(serde_json::json!({"nodes": []})) }).post(move || {
                    let p = p.clone();
                    async move {
                        p.fetch_add(1, Ordering::SeqCst);
                        axum::http::StatusCode::SERVICE_UNAVAILABLE
                    }
                }),
            );
            axum::serve(socket.listen(64).unwrap(), router).await.unwrap();
        });
        let c = Control::new(&format!("http://{addr}"), "t").unwrap();
        let started = std::time::Instant::now();
        assert_eq!(c.get("/v1/fleet").await.unwrap(), serde_json::json!({"nodes": []}));
        assert!(started.elapsed() >= Duration::from_secs(3));
        assert!(c.post_for("/v1/fleet", &serde_json::json!({}), None).await.is_err());
        assert_eq!(posts.load(Ordering::SeqCst), 1, "a POST that reached it is sent once");
    }

    #[test]
    fn a_refusal_reads_as_the_control_planes_words() {
        assert_eq!(super::words(r#"{"code": -32001, "message": "laptop has no room"}"#), "laptop has no room");
        assert_eq!(super::words(" plain words\n"), "plain words");
        assert_eq!(super::words(r#"{"error": "x"}"#), r#"{"error": "x"}"#);
    }
}
