//! A small history of the machine, kept in the plugin's state directory: one sample an hour for 30 days (each disk's
//! free space, the memory in use, memory pressure). Readings keep only the newest figures, so forecasts come from here:
//! the days until each disk fills at the last week's rate, and the week's peak memory use.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::model::{DiskForecast, Forecast, Host};

/// One sample an hour.
const EVERY: SignedDuration = SignedDuration::from_hours(1);
const KEEP: SignedDuration = SignedDuration::from_hours(24 * 30);
/// Forecasts look at the last week, and need at least this much of it.
const WINDOW: SignedDuration = SignedDuration::from_hours(24 * 7);
const MIN_SPAN: SignedDuration = SignedDuration::from_hours(6);
/// A disk further from full than this isn't worth forecasting.
const HORIZON_DAYS: f64 = 60.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sample {
    pub at: Timestamp,
    /// Free bytes per mount point.
    pub disks: BTreeMap<String, u64>,
    pub mem_used_pct: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_pressure: Option<f64>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct History {
    pub samples: Vec<Sample>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

impl History {
    /// The history in `dir`, or an empty one (a file that can't be read starts afresh: it's only history).
    pub fn open(dir: &Path) -> History {
        let path = dir.join("history.json");
        let mut h: History =
            std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        h.path = Some(path);
        h
    }

    /// Take a sample if the last one is an hour old; answers whether one was taken. Saving failures are logged: the
    /// figures still go out, only the forecast loses its memory.
    pub fn record(&mut self, h: &Host, now: Timestamp) -> bool {
        // An hour since the last, or a clock that went back (then the new time line starts here).
        if self.samples.last().is_some_and(|s| now >= s.at && now.duration_since(s.at) < EVERY) {
            return false;
        }
        let used = if h.mem_total == 0 {
            0.0
        } else {
            (h.mem_total - h.mem_available.min(h.mem_total)) as f64 * 100.0 / h.mem_total as f64
        };
        self.samples.push(Sample {
            at: now,
            disks: h.disks.iter().map(|d| (d.mount.clone(), d.avail)).collect(),
            mem_used_pct: (used * 10.0).round() / 10.0,
            mem_pressure: h.pressure.memory.map(|p| p.some10),
        });
        let cutoff = now - KEEP;
        self.samples.retain(|s| s.at >= cutoff && s.at <= now);
        if let Err(e) = self.save() {
            tracing::warn!("saving the capacity history: {e}");
        }
        true
    }

    fn save(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(self).map_err(std::io::Error::other)?)?;
        std::fs::rename(tmp, path)
    }

    /// Forecasts from the last week: each disk losing space, with the days until it's full at that rate (only those
    /// within the horizon), and the week's peaks.
    pub fn forecast(&self, h: &Host, now: Timestamp) -> Forecast {
        let since = now - WINDOW;
        let week: Vec<&Sample> = self.samples.iter().filter(|s| s.at >= since).collect();
        let mut disks = vec![];
        for d in &h.disks {
            let mut points: Vec<(f64, f64)> = week
                .iter()
                .filter_map(|s| s.disks.get(&d.mount).map(|a| (s.at.as_second() as f64, *a as f64)))
                .collect();
            // The figure now, unless the history's newest sample is this very moment.
            if points.last().is_none_or(|p| p.0 < now.as_second() as f64) {
                points.push((now.as_second() as f64, d.avail as f64));
            }
            // Fit only since the last big jump in free space (a clean-up, a resize): what came before says nothing
            // about the rate now.
            let jump = (d.total as f64 * 0.05).max(2.0 * (1u64 << 30) as f64);
            if let Some(cut) = points.windows(2).rposition(|w| w[1].1 - w[0].1 > jump) {
                points.drain(..=cut);
            }
            let span = match (points.first(), points.last()) {
                (Some(a), Some(b)) => b.0 - a.0,
                _ => 0.0,
            };
            if span < MIN_SPAN.as_secs() as f64 {
                continue;
            }
            let Some((slope, fit)) = fit(&points) else { continue };
            if slope >= 0.0 {
                continue;
            }
            let days = d.avail as f64 / -slope / 86_400.0;
            if days <= HORIZON_DAYS {
                disks.push(DiskForecast {
                    mount: d.mount.clone(),
                    days_to_full: (days * 10.0).round() / 10.0,
                    span_hours: (span / 3600.0).round() as u64,
                    fit: (fit * 100.0).round() / 100.0,
                });
            }
        }
        disks.sort_by(|a, b| a.days_to_full.total_cmp(&b.days_to_full));
        let week_peak_mem_pct =
            week.iter().map(|s| s.mem_used_pct).fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))));
        let week_peak_mem_pressure =
            week.iter().filter_map(|s| s.mem_pressure).fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))));
        Forecast { disks, week_peak_mem_pct, week_peak_mem_pressure, samples: week.len() }
    }
}

/// The least-squares slope of y over x and how well the line fits (R², 0 to 1); None for fewer than two distinct x.
fn fit(points: &[(f64, f64)]) -> Option<(f64, f64)> {
    let slope = slope(points)?;
    let n = points.len() as f64;
    let mx = points.iter().map(|p| p.0).sum::<f64>() / n;
    let my = points.iter().map(|p| p.1).sum::<f64>() / n;
    let total: f64 = points.iter().map(|p| (p.1 - my).powi(2)).sum();
    let resid: f64 = points.iter().map(|p| (p.1 - (my + slope * (p.0 - mx))).powi(2)).sum();
    let r2 = if total == 0.0 { 1.0 } else { (1.0 - resid / total).clamp(0.0, 1.0) };
    Some((slope, r2))
}

/// The least-squares slope of y over x; None for fewer than two distinct x.
fn slope(points: &[(f64, f64)]) -> Option<f64> {
    let n = points.len() as f64;
    if points.len() < 2 {
        return None;
    }
    let mx = points.iter().map(|p| p.0).sum::<f64>() / n;
    let my = points.iter().map(|p| p.1).sum::<f64>() / n;
    let sxx: f64 = points.iter().map(|p| (p.0 - mx).powi(2)).sum();
    if sxx == 0.0 {
        return None;
    }
    let sxy: f64 = points.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    Some(sxy / sxx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Disk;

    const GB: u64 = 1 << 30;

    fn host(avail: u64) -> Host {
        Host {
            mem_total: 16 * GB,
            mem_available: 4 * GB,
            disks: vec![Disk { mount: "/".into(), device: "/dev/sda1".into(), total: 100 * GB, avail }],
            ..Default::default()
        }
    }

    #[test]
    fn a_disk_losing_space_gets_a_date_and_one_that_isnt_doesnt() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::open(dir.path());
        let t0: Timestamp = "2026-11-20T00:00:00Z".parse().unwrap();
        // 2 GB a day for three days, sampled hourly.
        for hour in 0..72 {
            let avail = 20 * GB - (hour as u64 * 2 * GB / 24);
            assert!(h.record(&host(avail), t0 + SignedDuration::from_hours(hour)));
        }
        assert!(!h.record(&host(GB), t0 + SignedDuration::from_hours(71) + SignedDuration::from_mins(30)));
        let now = t0 + SignedDuration::from_hours(72);
        let f = h.forecast(&host(14 * GB), now);
        assert_eq!(f.disks.len(), 1);
        assert!((f.disks[0].days_to_full - 7.0).abs() < 0.3, "{f:?}");
        assert_eq!(f.disks[0].span_hours, 72);
        assert!(f.disks[0].fit > 0.99);
        assert_eq!(f.week_peak_mem_pct, Some(75.0));
        // Saved, and read back.
        assert_eq!(History::open(dir.path()).samples.len(), 72);
        // Steady: no forecast.
        let mut steady = History::default();
        for hour in 0..24 {
            steady.record(&host(50 * GB), t0 + SignedDuration::from_hours(hour));
        }
        assert!(steady.forecast(&host(50 * GB), t0 + SignedDuration::from_hours(24)).disks.is_empty());
    }

    #[test]
    fn a_clean_up_starts_the_fit_again() {
        let mut h = History::default();
        let t0: Timestamp = "2026-11-20T00:00:00Z".parse().unwrap();
        // Filling fast for two days, then 40 GB cleaned up, then steady.
        for hour in 0..48u64 {
            h.record(&host(60 * GB - hour * GB), t0 + SignedDuration::from_hours(hour as i64));
        }
        for hour in 48..60u64 {
            h.record(&host(52 * GB), t0 + SignedDuration::from_hours(hour as i64));
        }
        let f = h.forecast(&host(52 * GB), t0 + SignedDuration::from_hours(60));
        assert!(f.disks.is_empty(), "{f:?}");
    }

    #[test]
    fn too_little_history_forecasts_nothing() {
        let mut h = History::default();
        let t0 = Timestamp::now();
        h.record(&host(20 * GB), t0);
        assert!(h.forecast(&host(10 * GB), t0 + SignedDuration::from_hours(2)).disks.is_empty());
        assert_eq!(slope(&[(1.0, 1.0)]), None);
        assert_eq!(slope(&[(0.0, 0.0), (1.0, 2.0), (2.0, 4.0)]), Some(2.0));
    }
}
