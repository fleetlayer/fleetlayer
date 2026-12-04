//! macOS: what `sysctl`, `vm_stat`, `iostat` and `pmset` print. None of them needs a privacy permission.

/// `vm.loadavg`: `{ 1.23 1.45 1.67 }`; the first.
pub fn parse_loadavg(s: &str) -> Option<f64> {
    s.trim().trim_start_matches('{').split_whitespace().next()?.parse().ok()
}

/// `vm.swapusage`: `total = 2048.00M  used = 1024.50M  free = 1023.50M  (encrypted)`. Answers (total, used) bytes.
pub fn parse_swapusage(s: &str) -> Option<(u64, u64)> {
    let field = |name: &str| -> Option<u64> {
        let rest = s.split(&format!("{name} = ")).nth(1)?;
        let v = rest.split_whitespace().next()?;
        let (num, unit) = v.split_at(v.len().checked_sub(1)?);
        let n: f64 = num.parse().ok()?;
        let mult = match unit {
            "K" => 1024.0,
            "M" => 1024.0 * 1024.0,
            "G" => 1024.0 * 1024.0 * 1024.0,
            _ => return None,
        };
        Some((n * mult) as u64)
    };
    Some((field("total")?, field("used")?))
}

/// `kern.memorystatus_vm_pressure_level`: 1 normal, 2 warn, 4 critical.
pub fn pressure_word(level: &str) -> Option<&'static str> {
    match level.trim() {
        "0" | "1" => Some("normal"),
        "2" => Some("warn"),
        "4" => Some("critical"),
        _ => None,
    }
}

/// Available memory from `vm_stat`: free, inactive, speculative and purgeable pages, which the system hands out
/// before it compresses or swaps. Activity Monitor's figures differ a little; the pressure level is the signal.
pub fn parse_vm_stat_available(s: &str) -> Option<u64> {
    let page: u64 = s.lines().next()?.split("page size of ").nth(1)?.split_whitespace().next()?.parse().ok()?;
    let pages = |name: &str| -> u64 {
        s.lines()
            .find_map(|l| l.strip_prefix(&format!("{name}:")))
            .and_then(|v| v.trim().trim_end_matches('.').parse().ok())
            .unwrap_or(0)
    };
    let n = pages("Pages free") + pages("Pages inactive") + pages("Pages speculative") + pages("Pages purgeable");
    Some(n * page)
}

/// Bytes swapped out since the machine started, from `vm_stat`'s `Swapouts` (pages) and its page size.
pub fn parse_vm_stat_swapouts(s: &str) -> Option<u64> {
    let page: u64 = s.lines().next()?.split("page size of ").nth(1)?.split_whitespace().next()?.parse().ok()?;
    let pages: u64 = s.lines().find_map(|l| l.strip_prefix("Swapouts:"))?.trim().trim_end_matches('.').parse().ok()?;
    Some(pages * page)
}

/// `iostat -n 0 -c 2 -w 1`: the last line's `id` column is the idle share of the last second. Answers busy %.
pub fn parse_iostat_busy(s: &str) -> Option<f64> {
    let lines: Vec<&str> = s.lines().filter(|l| !l.trim().is_empty()).collect();
    let header = lines.iter().position(|l| l.split_whitespace().any(|w| w == "id"))?;
    let idx = lines[header].split_whitespace().position(|w| w == "id")?;
    let last = lines.last()?;
    if lines.len() <= header + 1 {
        return None;
    }
    let idle: f64 = last.split_whitespace().nth(idx)?.parse().ok()?;
    Some(crate::linux::round1((100.0 - idle).clamp(0.0, 100.0)))
}

/// `pmset -g batt`: `Now drawing from 'Battery Power'` and ` -InternalBattery-0 (id=…)`, a tab, `87%; discharging; …`.
pub fn parse_pmset(s: &str) -> crate::model::Power {
    let on_battery = s.contains("'Battery Power'");
    let battery_pct = s
        .lines()
        .find(|l| l.contains("InternalBattery"))
        .and_then(|l| l.split('\t').nth(1).or_else(|| l.split(')').nth(1)))
        .and_then(|rest| rest.trim().split('%').next())
        .and_then(|n| n.trim().parse().ok());
    crate::model::Power { on_battery, battery_pct }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sysctl_outputs() {
        assert_eq!(parse_loadavg("{ 2.51 1.97 1.80 }\n"), Some(2.51));
        assert_eq!(
            parse_swapusage("total = 2048.00M  used = 1024.50M  free = 1023.50M  (encrypted)\n"),
            Some((2048 * 1024 * 1024, (1024.5 * 1024.0 * 1024.0) as u64))
        );
        assert_eq!(parse_swapusage("total = 0.00M  used = 0.00M  free = 0.00M  (encrypted)"), Some((0, 0)));
        assert_eq!(pressure_word("4\n"), Some("critical"));
        assert_eq!(pressure_word("1"), Some("normal"));
    }

    #[test]
    fn vm_stat_available() {
        let s = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free:                               10.\nPages active:                            999.\nPages inactive:                           20.\nPages speculative:                         5.\nPages purgeable:                           1.\n";
        assert_eq!(parse_vm_stat_available(s), Some(36 * 16384));
        assert_eq!(parse_vm_stat_swapouts(s), None, "an older vm_stat without Swapouts");
        let s = format!("{s}Swapins:                             900.\nSwapouts:                           1200.\n");
        assert_eq!(parse_vm_stat_swapouts(&s), Some(1200 * 16384));
    }

    #[test]
    fn iostat_busy() {
        let s = "    cpu    load average\n us sy id   1m   5m   15m\n 10  5 85  2.10 1.90 1.80\n 30 10 60  2.10 1.90 1.80\n";
        assert_eq!(parse_iostat_busy(s), Some(40.0));
    }

    #[test]
    fn pmset_battery() {
        let p = parse_pmset(
            "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1234)\t87%; discharging; 5:01 remaining present: true\n",
        );
        assert!(p.on_battery);
        assert_eq!(p.battery_pct, Some(87.0));
        let desk = parse_pmset("Now drawing from 'AC Power'\n");
        assert!(!desk.on_battery);
        assert_eq!(desk.battery_pct, None);
    }
}
