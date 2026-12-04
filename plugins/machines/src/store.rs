//! One record per machine in the state directory (`machines/<name>.json`, written by rename), and the arithmetic of
//! what machines cost. A record holds the provider's IDs, the node's name and public key, the pinned SSH host key
//! (in its own known-hosts file beside it), the state and step, timings and the runs that cost money. Never a token,
//! never a private key in the clear.
//!
//! The record is written, with the machine's ID, before anything is made at the provider, and every resource carries
//! that ID as a label: a crash between "made" and "recorded" leaves a server the next reconcile adopts by its label.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Its node is being reserved on the control plane.
    Reserving,
    /// Being made, at `step`.
    Creating,
    Ready,
    Pausing,
    /// A snapshot, no server.
    Paused,
    Resuming,
    Destroying,
    /// Stopped at a step it couldn't get past; still running (and costing) within its lifetime.
    Failed,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::Reserving => "reserving",
            State::Creating => "creating",
            State::Ready => "ready",
            State::Pausing => "pausing",
            State::Paused => "paused",
            State::Resuming => "resuming",
            State::Destroying => "destroying",
            State::Failed => "failed",
        }
    }
}

/// A stretch of time a server ran, at its hourly price (the server's and its IPv4 address's).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub from: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Timestamp>,
    pub hourly: f64,
}

/// A stretch of time a snapshot was kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Kept {
    pub from: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Timestamp>,
    pub gb: f64,
    pub gb_month: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub at: Timestamp,
    pub what: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Machine {
    /// `m-` and 12 hex digits: the label on everything made for it.
    pub id: String,
    pub name: String,
    pub profile: String,
    pub account: String,
    pub state: State,
    /// Where creating or resuming has got to (`server`, `boot`, `ssh`, `install`, `keys`, `join`, `linked`,
    /// `setup`, `ready`), or pausing (`drain`, `clean`, `suspend`, `snapshot`, `delete`).
    #[serde(default)]
    pub step: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_id: Option<String>,
    /// The snapshot being made by a pause, until it's done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_image: Option<String>,
    pub server_type: String,
    #[serde(default)]
    pub location: String,
    /// The node's public key (`age1...`), which its join tokens are bound to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_by: Option<String>,
    #[serde(default)]
    pub reason: String,
    pub currency: String,
    pub created_at: Timestamp,
    /// The last create or resume: lifetimes count from here.
    pub started_at: Timestamp,
    pub lifetime_ends_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    #[serde(default)]
    pub runs: Vec<Run>,
    #[serde(default)]
    pub snapshots: Vec<Kept>,
    /// How long its last snapshot took, for the next one's timeout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_secs: Option<i64>,
    /// What it was doing when it failed, and when: a failed machine is put right (paused back or destroyed) after a
    /// grace period, by what it was doing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_from: Option<State>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_at: Option<Timestamp>,
    /// What a create or resume expects it to cost an hour, counted in the month's spend until its server's run
    /// starts, so creates a few seconds apart can't each pass the limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planned_hourly: Option<f64>,
    /// Since when its node has been idle, as the control plane's `node.idle` said (profiles with `idle:` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_since: Option<Timestamp>,
    /// How many times a pause has failed since it last paused or resumed: a forced pause that keeps failing goes on
    /// without the box's own steps.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pause_failures: u32,
    /// The port its tunnel's listener had on the provisioner (`reach: tunnel`), taken again after a restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tunnel_port: Option<u16>,
    /// Alerts already sent, by kind, so each is sent once (`lifetime-warning`, `orphaned`, `traffic`).
    #[serde(default)]
    pub told: BTreeMap<String, Timestamp>,
    #[serde(default)]
    pub steps: Vec<Step>,
}

const STEPS_KEPT: usize = 30;

impl Machine {
    pub fn note(&mut self, what: impl Into<String>) {
        self.steps.push(Step { at: Timestamp::now(), what: what.into() });
        if self.steps.len() > STEPS_KEPT {
            let drop = self.steps.len() - STEPS_KEPT;
            self.steps.drain(..drop);
        }
    }

    /// A server of it exists at the provider (or may: one is being made).
    pub fn has_server(&self) -> bool {
        self.server_id.is_some()
    }

    pub fn start_run(&mut self, hourly: f64, at: Timestamp) {
        if self.runs.last().is_none_or(|r| r.to.is_some()) {
            self.runs.push(Run { from: at, to: None, hourly });
        }
    }

    pub fn end_run(&mut self, at: Timestamp) {
        if let Some(r) = self.runs.last_mut().filter(|r| r.to.is_none()) {
            r.to = Some(at);
        }
    }

    pub fn hourly(&self) -> f64 {
        self.runs.last().map_or(0.0, |r| r.hourly)
    }

    /// What it cost between `from` and `to`: each run's started hours in that window times its price, and each
    /// snapshot's GB-months.
    pub fn cost_between(&self, from: Timestamp, to: Timestamp) -> f64 {
        let mut c = 0.0;
        for r in &self.runs {
            let (a, b) = (r.from.max(from), r.to.unwrap_or(to).min(to));
            if b > a {
                // Billed per started hour.
                let secs = b.as_second() - a.as_second();
                c += ((secs + 3599) / 3600) as f64 * r.hourly;
            }
        }
        for k in &self.snapshots {
            let (a, b) = (k.from.max(from), k.to.unwrap_or(to).min(to));
            if b > a {
                let months = (b.as_second() - a.as_second()) as f64 / (30.0 * 86_400.0);
                c += months * k.gb * k.gb_month;
            }
        }
        c
    }
}

/// The month `now` is in, as [start, end) in UTC.
pub fn month(now: Timestamp) -> (Timestamp, Timestamp) {
    use jiff::tz::Offset;
    let first = Offset::UTC.to_datetime(now).date().first_of_month();
    let next = first.checked_add(jiff::Span::new().months(1)).unwrap_or(first);
    let at =
        |d: jiff::civil::Date| Offset::UTC.to_timestamp(d.to_datetime(jiff::civil::Time::midnight())).unwrap_or(now);
    (at(first), at(next))
}

/// Round a money figure to cents.
pub fn cents(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// Hours in a duration, as started hours.
pub fn started_hours(d: SignedDuration) -> f64 {
    ((d.as_secs().max(0) + 3599) / 3600) as f64
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn open(state_dir: &Path) -> std::io::Result<Store> {
        let dir = state_dir.join("machines");
        std::fs::create_dir_all(&dir)?;
        Ok(Store { dir })
    }

    pub fn known_hosts(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.known_hosts"))
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.json"))
    }

    pub fn load(&self) -> anyhow::Result<BTreeMap<String, Machine>> {
        let mut out = BTreeMap::new();
        for e in std::fs::read_dir(&self.dir)? {
            let p = e?.path();
            if p.extension().and_then(|x| x.to_str()) != Some("json") {
                continue;
            }
            let text = std::fs::read_to_string(&p)?;
            let m: Machine =
                serde_json::from_str(&text).map_err(|e| anyhow::anyhow!("reading {}: {e}", p.display()))?;
            out.insert(m.name.clone(), m);
        }
        Ok(out)
    }

    pub fn save(&self, m: &Machine) -> std::io::Result<()> {
        write_atomic(&self.file(&m.name), serde_json::to_string_pretty(m).unwrap_or_default().as_bytes())
    }

    /// A destroyed machine's record goes to `ended/`, kept for `machines list` to say what it cost.
    pub fn end(&self, m: &Machine) -> std::io::Result<()> {
        let ended = self.dir.join("ended");
        std::fs::create_dir_all(&ended)?;
        write_atomic(
            &ended.join(format!("{}-{}.json", m.name, m.id)),
            serde_json::to_string_pretty(m).unwrap_or_default().as_bytes(),
        )?;
        let _ = std::fs::remove_file(self.known_hosts(&m.id));
        std::fs::remove_file(self.file(&m.name))
    }

    /// The machines destroyed this month, for the month's spend.
    pub fn ended_since(&self, since: Timestamp) -> Vec<Machine> {
        let Ok(entries) = std::fs::read_dir(self.dir.join("ended")) else { return vec![] };
        entries
            .flatten()
            .filter_map(|e| serde_json::from_str::<Machine>(&std::fs::read_to_string(e.path()).ok()?).ok())
            .filter(|m| {
                m.runs.iter().any(|r| r.to.is_none_or(|t| t >= since))
                    || m.snapshots.iter().any(|k| k.to.is_none_or(|t| t >= since))
            })
            .collect()
    }
}

/// Replace a file so a crash leaves the old or the new one whole (mode 0600).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)?;
    if let Some(d) = path.parent()
        && let Ok(dir) = std::fs::File::open(d)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    #[test]
    fn runs_cost_started_hours_in_the_window() {
        let mut m: Machine = serde_json::from_value(serde_json::json!({
            "id": "m-1", "name": "build-1", "profile": "build", "account": "h", "state": "ready",
            "serverType": "cx22", "currency": "EUR", "createdAt": "2026-11-30T23:30:00Z",
            "startedAt": "2026-11-30T23:30:00Z", "lifetimeEndsAt": "2026-12-01T11:30:00Z"}))
        .unwrap();
        m.start_run(0.01, t("2026-11-30T23:30:00Z"));
        m.end_run(t("2026-12-01T01:10:00Z"));
        let (a, b) = month(t("2026-12-15T00:00:00Z"));
        assert_eq!((a, b), (t("2026-12-01T00:00:00Z"), t("2027-01-01T00:00:00Z")));
        // December holds 1h10m of it: two started hours.
        assert!((m.cost_between(a, b) - 0.02).abs() < 1e-9);
        m.snapshots.push(Kept {
            from: t("2026-12-01T00:00:00Z"),
            to: Some(t("2026-12-31T00:00:00Z")),
            gb: 10.0,
            gb_month: 0.0143,
        });
        assert!((m.cost_between(a, b) - (0.02 + 0.143)).abs() < 1e-9);
        assert_eq!(cents(0.1234), 0.12);
    }

    #[test]
    fn records_are_saved_whole_and_ended_ones_kept() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(dir.path()).unwrap();
        let m: Machine = serde_json::from_value(serde_json::json!({
            "id": "m-1", "name": "build-1", "profile": "build", "account": "h", "state": "creating", "step": "server",
            "serverType": "cx22", "currency": "EUR", "createdAt": "2026-12-01T00:00:00Z",
            "startedAt": "2026-12-01T00:00:00Z", "lifetimeEndsAt": "2026-12-01T12:00:00Z",
            "runs": [{"from": "2026-12-01T00:00:00Z", "hourly": 0.01}]}))
        .unwrap();
        s.save(&m).unwrap();
        assert_eq!(s.load().unwrap()["build-1"], m);
        s.end(&m).unwrap();
        assert!(s.load().unwrap().is_empty());
        assert_eq!(s.ended_since(t("2026-12-01T00:00:00Z")).len(), 1);
    }
}
