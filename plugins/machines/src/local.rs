//! The `local` provider: servers are folders under the account's `root` (`servers/<id>/`), snapshots are copies of
//! them (`images/<id>/`), and each has a `meta.json` with its labels. For tests and for trying the plugin out without
//! renting anything: a box's commands run in its folder (`crate::transport::Local`), and a node started there links
//! to the control plane like any other.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use jiff::Timestamp;
use serde_json::{Value, json};

use crate::provider::{
    ErrorKind, Image, ImageStatus, Labels, Provider, ProviderError, Resource, Result, Server, ServerSpec, ServerStatus,
    TypeInfo,
};

pub struct LocalProvider {
    root: PathBuf,
}

impl LocalProvider {
    pub fn new(root: PathBuf) -> Self {
        LocalProvider { root }
    }

    fn dir(&self, kind: &str) -> PathBuf {
        self.root.join(kind)
    }

    fn new_id(&self) -> String {
        format!("{}{:04}", Timestamp::now().as_millisecond(), std::process::id() % 10_000)
    }

    fn read(&self, kind: &str, id: &str) -> Option<Value> {
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return None;
        }
        let text = std::fs::read_to_string(self.dir(kind).join(id).join("meta.json")).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn all(&self, kind: &str, labels: &Labels) -> Vec<Value> {
        let Ok(entries) = std::fs::read_dir(self.dir(kind)) else { return vec![] };
        let mut out: Vec<Value> = entries
            .flatten()
            .filter_map(|e| self.read(kind, &e.file_name().to_string_lossy()))
            .filter(|m| labels.iter().all(|(k, v)| m["labels"][k].as_str() == Some(v)))
            .collect();
        out.sort_by_key(|m| m["id"].as_str().unwrap_or("").to_string());
        out
    }

    fn write(&self, kind: &str, id: &str, meta: &Value) -> Result<()> {
        let d = self.dir(kind).join(id);
        std::fs::create_dir_all(&d).map_err(io)?;
        std::fs::write(d.join("meta.json"), meta.to_string()).map_err(io)
    }

    fn server(&self, m: &Value) -> Server {
        let id = m["id"].as_str().unwrap_or("").to_string();
        Server {
            name: m["name"].as_str().unwrap_or("").to_string(),
            status: if m["off"] == true { ServerStatus::Off } else { ServerStatus::Running },
            // A local box's "address" is its folder.
            ipv4: Some(self.dir("servers").join(&id).display().to_string()),
            ipv6: None,
            labels: labels(m),
            created: m["created"].as_str().and_then(|c| c.parse().ok()),
            location: m["location"].as_str().unwrap_or("").to_string(),
            server_type: m["type"].as_str().unwrap_or("").to_string(),
            outgoing_traffic: Some(0),
            included_traffic: Some(1 << 40),
            id,
        }
    }
}

fn io(e: std::io::Error) -> ProviderError {
    ProviderError::new(ErrorKind::Other, e.to_string())
}

fn labels(m: &Value) -> Labels {
    m["labels"]
        .as_object()
        .map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect())
        .unwrap_or_default()
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let t = e.file_type()?;
        let dest = to.join(e.file_name());
        if t.is_dir() {
            copy_dir(&e.path(), &dest)?;
        } else if t.is_file() {
            std::fs::copy(e.path(), dest)?;
        } else if t.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(e.path())?, dest)?;
        }
    }
    Ok(())
}

#[async_trait]
impl Provider for LocalProvider {
    async fn server_type(&self, name: &str) -> Result<TypeInfo> {
        Ok(TypeInfo {
            name: name.to_string(),
            architecture: if std::env::consts::ARCH == "aarch64" { "arm".into() } else { "x86".into() },
            available: vec!["here".into()],
            hourly: [("here".to_string(), 0.01)].into(),
            currency: "EUR".into(),
            ipv4_hourly: 0.0,
            snapshot_gb_month: 0.0,
        })
    }

    async fn create(&self, spec: &ServerSpec) -> Result<Server> {
        if spec.location != "here" {
            return Err(ProviderError::new(ErrorKind::Unavailable, format!("no capacity in {}", spec.location)));
        }
        let id = self.new_id();
        let d = self.dir("servers").join(&id);
        // From a snapshot: the folder as it was.
        if let Some(img) = self.read("images", &spec.image) {
            let from = self.dir("images").join(img["id"].as_str().unwrap_or(""));
            copy_dir(&from, &d).map_err(io)?;
        }
        if let Some(u) = &spec.user_data {
            std::fs::create_dir_all(&d).map_err(io)?;
            std::fs::write(d.join("user-data"), u).map_err(io)?;
        }
        let meta = json!({"id": id, "name": spec.name, "labels": spec.labels, "created": Timestamp::now().to_string(),
            "location": spec.location, "type": spec.server_type, "image": spec.image});
        self.write("servers", &id, &meta)?;
        Ok(self.server(&meta))
    }

    async fn get(&self, id: &str) -> Result<Option<Server>> {
        Ok(self.read("servers", id).map(|m| self.server(&m)))
    }

    async fn servers(&self, labels: &Labels) -> Result<Vec<Server>> {
        Ok(self.all("servers", labels).iter().map(|m| self.server(m)).collect())
    }

    async fn delete(&self, id: &str) -> Result<()> {
        if self.read("servers", id).is_some() {
            std::fs::remove_dir_all(self.dir("servers").join(id)).map_err(io)?;
        }
        Ok(())
    }

    async fn power_off(&self, id: &str) -> Result<()> {
        let Some(mut m) = self.read("servers", id) else {
            return Err(ProviderError::new(ErrorKind::NotFound, "no such server"));
        };
        m["off"] = json!(true);
        self.write("servers", id, &m)
    }

    async fn snapshot(&self, id: &str, description: &str, labels: &Labels) -> Result<Image> {
        if self.read("servers", id).is_none() {
            return Err(ProviderError::new(ErrorKind::NotFound, "no such server"));
        }
        let img = self.new_id();
        copy_dir(&self.dir("servers").join(id), &self.dir("images").join(&img)).map_err(io)?;
        let meta =
            json!({"id": img, "description": description, "labels": labels, "created": Timestamp::now().to_string()});
        self.write("images", &img, &meta)?;
        Ok(Image { id: img, status: ImageStatus::Available, labels: labels.clone(), size_gb: Some(0.0), created: None })
    }

    async fn image(&self, id: &str) -> Result<Option<Image>> {
        Ok(self.read("images", id).map(|m| Image {
            id: id.to_string(),
            status: ImageStatus::Available,
            labels: labels(&m),
            size_gb: Some(0.0),
            created: None,
        }))
    }

    async fn images(&self, l: &Labels) -> Result<Vec<Image>> {
        Ok(self
            .all("images", l)
            .iter()
            .map(|m| Image {
                id: m["id"].as_str().unwrap_or("").to_string(),
                status: ImageStatus::Available,
                labels: labels(m),
                size_gb: Some(0.0),
                created: None,
            })
            .collect())
    }

    async fn delete_image(&self, id: &str) -> Result<()> {
        if self.read("images", id).is_some() {
            std::fs::remove_dir_all(self.dir("images").join(id)).map_err(io)?;
        }
        Ok(())
    }

    async fn ensure_ssh_key(&self, _name: &str, _public_key: &str, _labels: &Labels) -> Result<String> {
        Ok("local".into())
    }

    async fn ensure_firewall(&self, _name: &str, _labels: &Labels) -> Result<String> {
        Ok("local".into())
    }

    async fn resources(&self, _labels: &Labels) -> Result<Vec<Resource>> {
        Ok(vec![])
    }

    async fn delete_resource(&self, _r: &Resource) -> Result<()> {
        Ok(())
    }
}
