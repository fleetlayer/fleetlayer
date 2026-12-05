//! `fleetlayer-cells rollout <release>`: move cells to a release in waves. Each wave sets `spec.release` on its
//! cells and waits until every one has either soaked healthy on it or been rolled back by the manager; the first
//! failure stops the rollout, leaving the cells already upgraded where they are (each one healthy) and the rest
//! untouched. Running it again carries on: cells already on the release are skipped. Cells labelled
//! `fleetlayer.dev/canary` go first.

use crate::crd::{CellStatus, Phase};

/// `1,10%,100%`: each wave as a count or a share of all the cells to upgrade, cumulative.
pub fn parse_waves(spec: &str) -> anyhow::Result<Vec<Wave>> {
    let mut waves = Vec::new();
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let wave = if let Some(pct) = part.strip_suffix('%') {
            let p: u32 = pct.parse().map_err(|_| anyhow::anyhow!("--waves: {part} isn't a percentage"))?;
            anyhow::ensure!((1..=100).contains(&p), "--waves: {part} isn't between 1% and 100%");
            Wave::Percent(p)
        } else {
            let n: usize = part.parse().map_err(|_| anyhow::anyhow!("--waves: {part} isn't a number of cells"))?;
            anyhow::ensure!(n > 0, "--waves: a wave has at least one cell");
            Wave::Count(n)
        };
        waves.push(wave);
    }
    anyhow::ensure!(!waves.is_empty(), "--waves: name at least one wave");
    Ok(waves)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Wave {
    Count(usize),
    Percent(u32),
}

/// How many cells have been reached at the end of each wave, for `total` cells: never fewer than the wave before,
/// and the last wave always reaches them all.
pub fn wave_ends(waves: &[Wave], total: usize) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut last = 0;
    for w in waves {
        let n = match *w {
            Wave::Count(n) => n,
            Wave::Percent(p) => (total * p as usize).div_ceil(100),
        }
        .clamp(last, total);
        if n > last {
            ends.push(n);
            last = n;
        }
    }
    if last < total {
        ends.push(total);
    }
    ends
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Waiting,
    Done,
    Failed(String),
}

/// Where one cell stands on its way to `target`.
pub fn outcome(status: Option<&CellStatus>, target: &str) -> Outcome {
    let Some(s) = status else { return Outcome::Waiting };
    if s.failed_release.as_deref() == Some(target) {
        return Outcome::Failed(s.message.clone().unwrap_or_else(|| format!("{target} was rolled back")));
    }
    if s.release == target && s.op.is_none() && s.phase == Phase::Running && s.healthy {
        return Outcome::Done;
    }
    if s.release == target && s.op.is_none() && s.phase == Phase::Failed {
        return Outcome::Failed(s.message.clone().unwrap_or_else(|| "failed".into()));
    }
    Outcome::Waiting
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crd::{Op, OpKind};

    #[test]
    fn waves_are_cumulative_and_reach_everyone() {
        let w = parse_waves("1, 10%, 50%").unwrap();
        assert_eq!(wave_ends(&w, 40), vec![1, 4, 20, 40]);
        assert_eq!(wave_ends(&w, 1), vec![1]);
        assert_eq!(wave_ends(&w, 0), Vec::<usize>::new());
        assert_eq!(wave_ends(&parse_waves("100%").unwrap(), 7), vec![7]);
        assert_eq!(wave_ends(&parse_waves("5,2").unwrap(), 10), vec![5, 10]);
    }

    #[test]
    fn bad_waves_are_refused() {
        for bad in ["", "0", "0%", "101%", "x"] {
            assert!(parse_waves(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn outcomes() {
        let mut s = CellStatus { release: "0.5.1".into(), phase: Phase::Upgrading, ..Default::default() };
        s.op = Some(Op { kind: OpKind::Upgrade, started: "x".into() });
        assert_eq!(outcome(Some(&s), "0.5.1"), Outcome::Waiting);
        s.op = None;
        s.phase = Phase::Running;
        s.healthy = true;
        assert_eq!(outcome(Some(&s), "0.5.1"), Outcome::Done);
        let back = CellStatus {
            release: "0.5.0".into(),
            failed_release: Some("0.5.1".into()),
            message: Some("went back".into()),
            ..Default::default()
        };
        assert_eq!(outcome(Some(&back), "0.5.1"), Outcome::Failed("went back".into()));
        assert_eq!(outcome(None, "0.5.1"), Outcome::Waiting);
    }
}
