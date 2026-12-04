//! Hetzner Cloud (https://docs.hetzner.cloud/): servers, snapshots, SSH keys, firewalls and primary IPs, over its
//! REST API with the person's token (one project, made for Fleetlayer's machines). What can be ordered comes from
//! `GET /server_types` (each location's `available`), never the price list, which still lists retired and
//! out-of-stock types. Errors keep Hetzner's codes apart: a quota (`resource_limit_exceeded`, raised only by hand in
//! the console) is never retried, a type out of stock (`resource_unavailable`, `placement_error`) moves on to the next
//! location.

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::provider::{
    ErrorKind, Image, ImageStatus, Labels, Provider, ProviderError, Resource, Result, Server, ServerSpec, ServerStatus,
    TypeInfo,
};

pub const API: &str = "https://api.hetzner.cloud/v1";

pub struct Hetzner {
    http: reqwest::Client,
    base: String,
    token: String,
}

impl Hetzner {
    pub fn new(token: String) -> Self {
        Hetzner::at(API, token)
    }

    /// A client of another address: a test's fake.
    pub fn at(base: &str, token: String) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_default();
        Hetzner { http, base: base.trim_end_matches('/').to_string(), token }
    }

    async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value> {
        let mut req = self.http.request(method, format!("{}{path}", self.base)).bearer_auth(&self.token);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.map_err(|e| {
            ProviderError::new(ErrorKind::Transient, format!("Hetzner didn't answer: {}", e.without_url()))
        })?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let v: Value =
            if text.trim().is_empty() { json!({}) } else { serde_json::from_str(&text).unwrap_or(json!({})) };
        if status.is_success() {
            return Ok(v);
        }
        Err(error_from(status.as_u16(), &v))
    }

    async fn get_json(&self, path: &str) -> Result<Value> {
        self.call(reqwest::Method::GET, path, None).await
    }

    /// Every page of a list (`key` is the list's field), up to 20 pages of 50. A longer list is an error, never a
    /// partial answer: the reconcile reads a server missing from the list as gone.
    async fn list(&self, path: &str, key: &str) -> Result<Vec<Value>> {
        let mut out = vec![];
        let sep = if path.contains('?') { '&' } else { '?' };
        for page in 1..=20 {
            let v = self.get_json(&format!("{path}{sep}per_page=50&page={page}")).await?;
            out.extend(v[key].as_array().cloned().unwrap_or_default());
            if v["meta"]["pagination"]["next_page"].is_null() {
                return Ok(out);
            }
        }
        Err(ProviderError::new(ErrorKind::Other, format!("more than 1000 {key} in the project: too many to list")))
    }
}

/// Hetzner's error answer in words, with a kind the plugin acts on.
pub fn error_from(status: u16, v: &Value) -> ProviderError {
    let code = v["error"]["code"].as_str().unwrap_or("");
    let message = v["error"]["message"].as_str().unwrap_or("no message");
    let kind = match (status, code) {
        (_, "resource_limit_exceeded") => ErrorKind::Quota,
        (_, "resource_unavailable" | "placement_error") => ErrorKind::Unavailable,
        (429, _) | (_, "rate_limit_exceeded") => ErrorKind::RateLimited,
        (401 | 403, _) | (_, "unauthorized" | "forbidden" | "token_readonly") => ErrorKind::Auth,
        (404, _) | (_, "not_found") => ErrorKind::NotFound,
        (500.., _) | (_, "server_error" | "timeout" | "unavailable" | "maintenance" | "conflict" | "locked") => {
            ErrorKind::Transient
        }
        _ => ErrorKind::Other,
    };
    let words = match kind {
        ErrorKind::Quota => format!(
            "Hetzner refused: a project limit is reached ({message}). Limits (dedicated cores, shared cores, primary \
             IPs, servers) are raised only by hand: Hetzner's console, the project's Limits page"
        ),
        ErrorKind::Auth => format!(
            "Hetzner refused the token ({message}): it's revoked, read-only, or for another project. Make a Read & Write \
             token in the project's Security page and put it in the account's token_file"
        ),
        _ => format!("Hetzner: {message} ({code}, HTTP {status})"),
    };
    ProviderError::new(kind, words)
}

fn selector(labels: &Labels) -> String {
    labels.iter().map(|(k, v)| format!("{k}=={v}")).collect::<Vec<_>>().join(",")
}

fn query(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn labels_of(v: &Value) -> Labels {
    v["labels"]
        .as_object()
        .map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect())
        .unwrap_or_default()
}

fn id_of(v: &Value) -> String {
    match &v["id"] {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => String::new(),
    }
}

fn price(v: &Value) -> Option<f64> {
    match v {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

pub fn server_of(v: &Value) -> Server {
    let status = match v["status"].as_str().unwrap_or("") {
        "initializing" | "starting" | "rebuilding" | "migrating" => ServerStatus::Starting,
        "running" => ServerStatus::Running,
        "off" | "stopping" => ServerStatus::Off,
        "deleting" => ServerStatus::Deleting,
        _ => ServerStatus::Other,
    };
    let net = &v["public_net"];
    // A /64: the box's own address is the network's ::1.
    let ipv6 = net["ipv6"]["ip"].as_str().map(|n| {
        let base = n.split('/').next().unwrap_or(n);
        if base.ends_with("::") { format!("{base}1") } else { base.to_string() }
    });
    Server {
        id: id_of(v),
        name: v["name"].as_str().unwrap_or("").to_string(),
        status,
        ipv4: net["ipv4"]["ip"].as_str().map(str::to_string),
        ipv6,
        labels: labels_of(v),
        created: v["created"].as_str().and_then(|c| c.parse().ok()),
        location: v["datacenter"]["location"]["name"].as_str().unwrap_or("").to_string(),
        server_type: v["server_type"]["name"].as_str().unwrap_or("").to_string(),
        outgoing_traffic: v["outgoing_traffic"].as_u64(),
        included_traffic: v["included_traffic"].as_u64(),
    }
}

fn image_of(v: &Value) -> Image {
    Image {
        id: id_of(v),
        status: match v["status"].as_str().unwrap_or("") {
            "creating" => ImageStatus::Creating,
            "available" => ImageStatus::Available,
            _ => ImageStatus::Other,
        },
        labels: labels_of(v),
        size_gb: v["image_size"].as_f64(),
        created: v["created"].as_str().and_then(|c| c.parse().ok()),
    }
}

/// A server type's answer, with the pricing's IPv4 fee: what can be ordered where, and for how much.
pub fn type_info(t: &Value, pricing: &Value) -> TypeInfo {
    let mut hourly = BTreeMap::new();
    for p in t["prices"].as_array().into_iter().flatten() {
        if let (Some(loc), Some(h)) = (p["location"].as_str(), price(&p["price_hourly"]["gross"])) {
            hourly.insert(loc.to_string(), h);
        }
    }
    // A location is available unless Hetzner says it isn't (`available: false`) or deprecates the type there.
    let available = t["locations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|l| l["available"].as_bool() != Some(false) && l["deprecation"].is_null())
        .filter_map(|l| l["name"].as_str().map(str::to_string))
        .collect();
    let ipv4_hourly = pricing["pricing"]["primary_ips"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["type"] == "ipv4")
        .and_then(|p| p["prices"].as_array()?.first().and_then(|x| price(&x["price_hourly"]["gross"])))
        .unwrap_or(0.0);
    let snapshot_gb_month = price(&pricing["pricing"]["image"]["price_per_gb_month"]["gross"]).unwrap_or(0.0143);
    TypeInfo {
        name: t["name"].as_str().unwrap_or("").to_string(),
        architecture: t["architecture"].as_str().unwrap_or("x86").to_string(),
        available,
        hourly,
        currency: pricing["pricing"]["currency"].as_str().unwrap_or("EUR").to_string(),
        ipv4_hourly,
        snapshot_gb_month,
    }
}

#[async_trait]
impl Provider for Hetzner {
    async fn server_type(&self, name: &str) -> Result<TypeInfo> {
        let v = self.get_json(&format!("/server_types?name={}", query(name))).await?;
        let Some(t) = v["server_types"].as_array().and_then(|a| a.first()).cloned() else {
            return Err(ProviderError::new(ErrorKind::Other, format!("Hetzner has no server type {name}")));
        };
        if !t["deprecation"].is_null() {
            return Err(ProviderError::new(
                ErrorKind::Unavailable,
                format!("Hetzner has retired server type {name}: pick another in the profile"),
            ));
        }
        let pricing = self.get_json("/pricing").await.unwrap_or_default();
        Ok(type_info(&t, &pricing))
    }

    async fn create(&self, spec: &ServerSpec) -> Result<Server> {
        let mut body = json!({
            "name": spec.name,
            "server_type": spec.server_type,
            "location": spec.location,
            "image": spec.image,
            "labels": spec.labels,
            "start_after_create": true,
            "public_net": {"enable_ipv4": spec.ipv4, "enable_ipv6": spec.ipv6},
        });
        if let Some(u) = &spec.user_data {
            body["user_data"] = json!(u);
        }
        if let Some(k) = &spec.ssh_key {
            body["ssh_keys"] = json!([k.parse::<u64>().map(Value::from).unwrap_or(json!(k))]);
        }
        if let Some(f) = &spec.firewall {
            body["firewalls"] = json!([{"firewall": f.parse::<u64>().map(Value::from).unwrap_or(json!(f))}]);
        }
        let v = self.call(reqwest::Method::POST, "/servers", Some(body)).await?;
        Ok(server_of(&v["server"]))
    }

    async fn get(&self, id: &str) -> Result<Option<Server>> {
        match self.get_json(&format!("/servers/{}", query(id))).await {
            Ok(v) => Ok(Some(server_of(&v["server"]))),
            Err(e) if e.kind == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn servers(&self, labels: &Labels) -> Result<Vec<Server>> {
        let list = self.list(&format!("/servers?label_selector={}", query(&selector(labels))), "servers").await?;
        Ok(list.iter().map(server_of).collect())
    }

    async fn delete(&self, id: &str) -> Result<()> {
        match self.call(reqwest::Method::DELETE, &format!("/servers/{}", query(id)), None).await {
            Ok(_) => Ok(()),
            Err(e) if e.kind == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    async fn power_off(&self, id: &str) -> Result<()> {
        self.call(reqwest::Method::POST, &format!("/servers/{}/actions/poweroff", query(id)), None).await.map(|_| ())
    }

    async fn snapshot(&self, id: &str, description: &str, labels: &Labels) -> Result<Image> {
        let body = json!({"type": "snapshot", "description": description, "labels": labels});
        let v = self
            .call(reqwest::Method::POST, &format!("/servers/{}/actions/create_image", query(id)), Some(body))
            .await?;
        Ok(image_of(&v["image"]))
    }

    async fn image(&self, id: &str) -> Result<Option<Image>> {
        match self.get_json(&format!("/images/{}", query(id))).await {
            Ok(v) => Ok(Some(image_of(&v["image"]))),
            Err(e) if e.kind == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn images(&self, labels: &Labels) -> Result<Vec<Image>> {
        let path = format!("/images?type=snapshot&label_selector={}", query(&selector(labels)));
        Ok(self.list(&path, "images").await?.iter().map(image_of).collect())
    }

    async fn delete_image(&self, id: &str) -> Result<()> {
        match self.call(reqwest::Method::DELETE, &format!("/images/{}", query(id)), None).await {
            Ok(_) => Ok(()),
            Err(e) if e.kind == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    async fn ensure_ssh_key(&self, name: &str, public_key: &str, labels: &Labels) -> Result<String> {
        let keys = self.list(&format!("/ssh_keys?label_selector={}", query(&selector(labels))), "ssh_keys").await?;
        let want = public_key.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
        if let Some(k) = keys.iter().find(|k| {
            k["public_key"].as_str().map(|p| p.split_whitespace().take(2).collect::<Vec<_>>().join(" ")).as_deref()
                == Some(want.as_str())
        }) {
            return Ok(id_of(k));
        }
        let body = json!({"name": name, "public_key": public_key, "labels": labels});
        match self.call(reqwest::Method::POST, "/ssh_keys", Some(body)).await {
            Ok(v) => Ok(id_of(&v["ssh_key"])),
            // The same key is in the project already, added by hand without our labels: use it as it is.
            Err(e) => {
                let all = self.list("/ssh_keys", "ssh_keys").await?;
                all.iter()
                    .find(|k| {
                        k["public_key"].as_str().map(|p| p.split_whitespace().take(2).collect::<Vec<_>>().join(" "))
                            == Some(want.clone())
                    })
                    .map(id_of)
                    .ok_or(e)
            }
        }
    }

    async fn ensure_firewall(&self, name: &str, labels: &Labels) -> Result<String> {
        let fws = self.list(&format!("/firewalls?label_selector={}", query(&selector(labels))), "firewalls").await?;
        if let Some(f) = fws.first() {
            return Ok(id_of(f));
        }
        let anywhere = json!(["0.0.0.0/0", "::/0"]);
        let body = json!({
            "name": name,
            "labels": labels,
            "rules": [
                {"direction": "in", "protocol": "tcp", "port": "22", "source_ips": anywhere, "description": "SSH, key only, for the provisioner"},
                {"direction": "in", "protocol": "icmp", "source_ips": anywhere},
            ],
        });
        let v = self.call(reqwest::Method::POST, "/firewalls", Some(body)).await?;
        Ok(id_of(&v["firewall"]))
    }

    async fn resources(&self, labels: &Labels) -> Result<Vec<Resource>> {
        let sel = query(&selector(labels));
        let mut out = vec![];
        for (kind, path, key) in [
            ("ssh key", "/ssh_keys", "ssh_keys"),
            ("firewall", "/firewalls", "firewalls"),
            ("primary ip", "/primary_ips", "primary_ips"),
        ] {
            for r in self.list(&format!("{path}?label_selector={sel}"), key).await? {
                let attached = match kind {
                    "primary ip" => !r["assignee_id"].is_null(),
                    "firewall" => r["applied_to"].as_array().is_some_and(|a| !a.is_empty()),
                    _ => false,
                };
                out.push(Resource {
                    kind,
                    id: id_of(&r),
                    name: r["name"].as_str().unwrap_or("").to_string(),
                    labels: labels_of(&r),
                    attached,
                });
            }
        }
        Ok(out)
    }

    async fn delete_resource(&self, r: &Resource) -> Result<()> {
        let path = match r.kind {
            "ssh key" => "/ssh_keys",
            "firewall" => "/firewalls",
            "primary ip" => "/primary_ips",
            other => return Err(ProviderError::new(ErrorKind::Other, format!("no such resource kind {other}"))),
        };
        match self.call(reqwest::Method::DELETE, &format!("{path}/{}", query(&r.id)), None).await {
            Ok(_) => Ok(()),
            Err(e) if e.kind == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_say_what_to_do() {
        let q =
            error_from(403, &json!({"error": {"code": "resource_limit_exceeded", "message": "dedicated core limit"}}));
        assert_eq!(q.kind, ErrorKind::Quota);
        assert!(q.message.contains("raised only by hand"), "{}", q.message);
        let u = error_from(412, &json!({"error": {"code": "resource_unavailable", "message": "no capacity"}}));
        assert_eq!(u.kind, ErrorKind::Unavailable);
        assert_eq!(error_from(429, &json!({})).kind, ErrorKind::RateLimited);
        assert_eq!(error_from(401, &json!({"error": {"code": "unauthorized", "message": "x"}})).kind, ErrorKind::Auth);
        assert_eq!(error_from(503, &json!({})).kind, ErrorKind::Transient);
        assert_eq!(
            error_from(409, &json!({"error": {"code": "uniqueness_error", "message": "x"}})).kind,
            ErrorKind::Other
        );
    }

    #[test]
    fn what_can_be_ordered_comes_from_the_type_not_the_price_list() {
        let t = json!({"name": "ccx33", "architecture": "x86", "deprecation": null,
            "prices": [{"location": "fsn1", "price_hourly": {"net": "0.07", "gross": "0.0833"}},
                       {"location": "hel1", "price_hourly": {"gross": "0.0833"}}],
            "locations": [{"name": "fsn1", "available": true, "deprecation": null},
                          {"name": "hel1", "available": false, "deprecation": null},
                          {"name": "nbg1", "deprecation": {"announced": "2026-01-01"}}]});
        let pricing = json!({"pricing": {"currency": "EUR", "image": {"price_per_gb_month": {"gross": "0.0143"}}, "primary_ips": [
            {"type": "ipv6", "prices": [{"price_hourly": {"gross": "0"}}]},
            {"type": "ipv4", "prices": [{"location": "fsn1", "price_hourly": {"gross": "0.0008"}}]}]}});
        let i = type_info(&t, &pricing);
        assert_eq!(i.available, ["fsn1"]);
        assert_eq!(i.hourly["fsn1"], 0.0833);
        assert_eq!((i.currency.as_str(), i.ipv4_hourly), ("EUR", 0.0008));
    }

    #[test]
    fn servers_read_their_addresses_and_labels() {
        let s = server_of(&json!({"id": 42, "name": "build-1", "status": "running",
            "public_net": {"ipv4": {"ip": "192.0.2.5"}, "ipv6": {"ip": "2001:db8:1:2::/64"}},
            "labels": {"fleetlayer.dev/machine": "m-1"}, "datacenter": {"location": {"name": "fsn1"}},
            "server_type": {"name": "cx22"}, "outgoing_traffic": 10, "included_traffic": 100}));
        assert_eq!((s.id.as_str(), s.status, s.address()), ("42", ServerStatus::Running, Some("192.0.2.5")));
        assert_eq!(s.ipv6.as_deref(), Some("2001:db8:1:2::1"));
        assert_eq!(s.labels["fleetlayer.dev/machine"], "m-1");
        assert_eq!(selector(&s.labels), "fleetlayer.dev/machine==m-1");
        assert_eq!(query("a==b,c/d"), "a%3D%3Db%2Cc%2Fd");
    }
}
