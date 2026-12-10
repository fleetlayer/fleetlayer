//! The names control planes claimed: one SQLite table in the relay's `dir`. A name is bound to the Ed25519 key that
//! claimed it, and only a tunnel signed by that key carries its connections.

use std::path::Path;
use std::str::FromStr;

use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode};

/// A name's letters: lowercase base32, which reads unambiguously and never spells a word that passes for a brand.
const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
pub const NAME_LEN: usize = 10;

pub async fn open(dir: &Path) -> anyhow::Result<SqlitePool> {
    std::fs::create_dir_all(dir)?;
    let options = SqliteConnectOptions::from_str("sqlite:relay.db")?
        .filename(dir.join("relay.db"))
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal);
    let db = SqlitePool::connect_with(options).await?;
    sqlx::migrate!("./migrations").run(&db).await?;
    Ok(db)
}

pub async fn memory() -> anyhow::Result<SqlitePool> {
    let db = SqlitePool::connect("sqlite::memory:").await?;
    sqlx::migrate!("./migrations").run(&db).await?;
    Ok(db)
}

/// A random label, `NAME_LEN` letters of [`ALPHABET`].
pub fn random_label() -> String {
    rand::random::<[u8; NAME_LEN]>().iter().map(|b| ALPHABET[(b & 31) as usize] as char).collect()
}

/// Whether `label` could be a name this relay gave out.
pub fn is_label(label: &str) -> bool {
    label.len() == NAME_LEN && label.bytes().all(|b| ALPHABET.contains(&b))
}

/// `ip` with an IPv4-mapped IPv6 address folded into IPv4, and an IPv6 address cut to its first `v6_bits`.
fn prefix(ip: std::net::IpAddr, v6_bits: u32) -> std::net::IpAddr {
    use std::net::{IpAddr, Ipv6Addr};
    match ip.to_canonical() {
        IpAddr::V4(v4) => IpAddr::V4(v4),
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (u128::MAX << (128 - v6_bits)))),
    }
}

/// Who a client's share of a name counts as: an IPv4 address, or an IPv6 /56. A home or a small server gets a /56 or
/// more of its own, so counting by /64 would let one person be hundreds of clients.
pub fn client_key(ip: std::net::IpAddr) -> std::net::IpAddr {
    prefix(ip, 56)
}

/// What the daily limit counts by: the IPv4 address or the IPv6 /48 (a tunnel broker hands out whole /48s), hashed
/// with a salt kept in the database's directory, so the table never holds an address.
pub fn address_hash(salt: &[u8], ip: std::net::IpAddr) -> String {
    let mut h = Sha256::new();
    h.update(salt);
    h.update(prefix(ip, 48).to_string().as_bytes());
    hex::encode(&h.finalize()[..16])
}

#[derive(Debug, PartialEq)]
pub enum Claim {
    /// The key's name: new, or the one it already had (claiming again is safe).
    Name { label: String, new: bool },
    /// This address has claimed its day's names.
    TooMany,
    /// The relay has given out its new names for these 7 days ([`Caps::per_week`]); the next one frees up at
    /// `frees_at` (Unix seconds), when the oldest of them leaves the 7 days.
    WeekFull { frees_at: i64 },
    /// The key's name is blocked.
    Blocked(String),
}

/// How many new names [`claim`] gives out.
#[derive(Debug, Clone, Copy)]
pub struct Caps {
    /// New names one address may claim in any 24 hours.
    pub per_day: u32,
    /// New names the whole relay gives out in any 7 days.
    pub per_week: u32,
}

const WEEK: i64 = 7 * 86_400;

pub async fn claim(db: &SqlitePool, key: &[u8], by: &str, now: i64, caps: Caps) -> anyhow::Result<Claim> {
    if let Some((label, blocked)) =
        sqlx::query_as::<_, (String, Option<String>)>("SELECT name, blocked FROM names WHERE key = ?")
            .bind(key)
            .fetch_optional(db)
            .await?
    {
        return Ok(match blocked {
            Some(why) => Claim::Blocked(why),
            None => Claim::Name { label, new: false },
        });
    }
    for _ in 0..8 {
        let label = random_label();
        // Counting and inserting in one statement, so claims racing each other can't all pass the count.
        let done = sqlx::query(
            "INSERT INTO names (name, key, created_at, created_by, last_seen) SELECT ?1, ?2, ?3, ?4, ?3 \
             WHERE (SELECT COUNT(*) FROM names WHERE created_by = ?4 AND created_at > ?5) < ?6 \
             AND (SELECT COUNT(*) FROM names WHERE created_at > ?7) < ?8 ON CONFLICT DO NOTHING",
        )
        .bind(&label)
        .bind(key)
        .bind(now)
        .bind(by)
        .bind(now - 86_400)
        .bind(i64::from(caps.per_day))
        .bind(now - WEEK)
        .bind(i64::from(caps.per_week))
        .execute(db)
        .await?;
        if done.rows_affected() == 1 {
            return Ok(Claim::Name { label, new: true });
        }
        let (today,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM names WHERE created_by = ? AND created_at > ?")
            .bind(by)
            .bind(now - 86_400)
            .fetch_one(db)
            .await?;
        if today >= i64::from(caps.per_day) {
            return Ok(Claim::TooMany);
        }
        if new_this_week(db, now).await? >= i64::from(caps.per_week) {
            let (oldest,): (Option<i64>,) = sqlx::query_as("SELECT MIN(created_at) FROM names WHERE created_at > ?")
                .bind(now - WEEK)
                .fetch_one(db)
                .await?;
            return Ok(Claim::WeekFull { frees_at: oldest.unwrap_or(now) + WEEK });
        }
        // The same key claimed in a race: hand back what it got.
        if let Some((label,)) =
            sqlx::query_as::<_, (String,)>("SELECT name FROM names WHERE key = ?").bind(key).fetch_optional(db).await?
        {
            return Ok(Claim::Name { label, new: false });
        }
    }
    anyhow::bail!("no free name after 8 tries")
}

/// New names given out in the 7 days before `now`.
pub async fn new_this_week(db: &SqlitePool, now: i64) -> anyhow::Result<i64> {
    let (n,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM names WHERE created_at > ?").bind(now - WEEK).fetch_one(db).await?;
    Ok(n)
}

/// The name's key, and why it's blocked if it is.
pub async fn key_of(db: &SqlitePool, label: &str) -> anyhow::Result<Option<(Vec<u8>, Option<String>)>> {
    Ok(sqlx::query_as("SELECT key, blocked FROM names WHERE name = ?").bind(label).fetch_optional(db).await?)
}

pub async fn touch(db: &SqlitePool, label: &str, now: i64) -> anyhow::Result<()> {
    sqlx::query("UPDATE names SET last_seen = ? WHERE name = ?").bind(now).bind(label).execute(db).await?;
    Ok(())
}

/// Adds `bytes` to the name's count for `month` (`2026-12`), starting it again in a new month. Returns the month's
/// total.
pub async fn add_bytes(db: &SqlitePool, label: &str, month: &str, bytes: u64) -> anyhow::Result<u64> {
    let bytes = i64::try_from(bytes).unwrap_or(i64::MAX);
    let row: Option<(i64,)> = sqlx::query_as(
        "UPDATE names SET month_bytes = CASE WHEN month = ?1 THEN month_bytes + ?2 ELSE ?2 END, month = ?1 \
         WHERE name = ?3 RETURNING month_bytes",
    )
    .bind(month)
    .bind(bytes)
    .bind(label)
    .fetch_optional(db)
    .await?;
    Ok(row.map_or(0, |(n,)| u64::try_from(n).unwrap_or(0)))
}

/// The name's bytes so far in `month`.
pub async fn month_bytes(db: &SqlitePool, label: &str, month: &str) -> anyhow::Result<u64> {
    let row: Option<(i64,)> = sqlx::query_as("SELECT month_bytes FROM names WHERE name = ? AND month = ?")
        .bind(label)
        .bind(month)
        .fetch_optional(db)
        .await?;
    Ok(row.map_or(0, |(n,)| u64::try_from(n).unwrap_or(0)))
}

/// Blocks a name (`why` set) or unblocks it (`None`). False when there's no such name.
pub async fn set_blocked(db: &SqlitePool, label: &str, why: Option<&str>) -> anyhow::Result<bool> {
    let done = sqlx::query("UPDATE names SET blocked = ? WHERE name = ?").bind(why).bind(label).execute(db).await?;
    Ok(done.rows_affected() == 1)
}

pub async fn blocked(db: &SqlitePool) -> anyhow::Result<Vec<String>> {
    Ok(sqlx::query_as::<_, (String,)>("SELECT name FROM names WHERE blocked IS NOT NULL")
        .fetch_all(db)
        .await?
        .into_iter()
        .map(|(n,)| n)
        .collect())
}

/// Releases names nobody has connected since `cutoff`. Blocked names stay, so a blocked key can't come back.
pub async fn sweep(db: &SqlitePool, cutoff: i64) -> anyhow::Result<u64> {
    let done =
        sqlx::query("DELETE FROM names WHERE last_seen < ? AND blocked IS NULL").bind(cutoff).execute(db).await?;
    Ok(done.rows_affected())
}

/// A blocked client: an address, or a prefix written `<address>/<bits>`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Blocked {
    pub net: std::net::IpAddr,
    pub bits: u32,
}

impl Blocked {
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let (addr, bits) = match text.split_once('/') {
            Some((a, b)) => (a, Some(b.parse::<u32>()?)),
            None => (text, None),
        };
        let net: std::net::IpAddr = addr.parse()?;
        let net = net.to_canonical();
        let max = if net.is_ipv4() { 32 } else { 128 };
        let bits = bits.unwrap_or(max);
        anyhow::ensure!(bits <= max && bits >= if net.is_ipv4() { 8 } else { 16 }, "{text}: a prefix too wide or long");
        Ok(Self { net: Self::cut(net, bits), bits })
    }

    fn cut(ip: std::net::IpAddr, bits: u32) -> std::net::IpAddr {
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
        match ip {
            IpAddr::V4(v4) => IpAddr::V4(Ipv4Addr::from(u32::from(v4) & u32::MAX.checked_shl(32 - bits).unwrap_or(0))),
            IpAddr::V6(v6) => {
                IpAddr::V6(Ipv6Addr::from(u128::from(v6) & u128::MAX.checked_shl(128 - bits).unwrap_or(0)))
            }
        }
    }

    pub fn contains(&self, ip: std::net::IpAddr) -> bool {
        let ip = ip.to_canonical();
        ip.is_ipv4() == self.net.is_ipv4() && Self::cut(ip, self.bits) == self.net
    }
}

impl std::fmt::Display for Blocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.net, self.bits)
    }
}

pub async fn block_client(db: &SqlitePool, b: Blocked, why: &str, now: i64) -> anyhow::Result<()> {
    sqlx::query("INSERT INTO blocked_clients (prefix, why, at) VALUES (?, ?, ?) ON CONFLICT (prefix) DO UPDATE SET why = excluded.why")
        .bind(b.to_string())
        .bind(why)
        .bind(now)
        .execute(db)
        .await?;
    Ok(())
}

/// False when that prefix wasn't blocked.
pub async fn unblock_client(db: &SqlitePool, b: Blocked) -> anyhow::Result<bool> {
    let done = sqlx::query("DELETE FROM blocked_clients WHERE prefix = ?").bind(b.to_string()).execute(db).await?;
    Ok(done.rows_affected() == 1)
}

pub async fn blocked_clients(db: &SqlitePool) -> anyhow::Result<Vec<Blocked>> {
    let rows: Vec<(String,)> = sqlx::query_as("SELECT prefix FROM blocked_clients").fetch_all(db).await?;
    Ok(rows.iter().filter_map(|(p,)| Blocked::parse(p).ok()).collect())
}

/// The salt for [`address_hash`], made the first time and kept beside the database.
pub fn salt(dir: &Path) -> anyhow::Result<Vec<u8>> {
    let path = dir.join("address-salt");
    match std::fs::read(&path) {
        Ok(s) if s.len() == 32 => Ok(s),
        Ok(_) => anyhow::bail!("{} isn't 32 bytes", path.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let s = rand::random::<[u8; 32]>().to_vec();
            std::fs::write(&path, &s)?;
            Ok(s)
        }
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(per_day: u32) -> Caps {
        Caps { per_day, per_week: 1000 }
    }

    #[tokio::test]
    async fn the_relay_gives_out_at_most_its_weeks_names() {
        let db = memory().await.unwrap();
        let caps = Caps { per_day: 5, per_week: 3 };
        // Three addresses, so only the week's cap can stop the fourth.
        for (i, by) in [(1u8, "a"), (2, "b"), (3, "c")] {
            assert!(matches!(claim(&db, &[i; 32], by, 1000, caps).await.unwrap(), Claim::Name { new: true, .. }));
        }
        assert_eq!(claim(&db, &[4; 32], "d", 1000, caps).await.unwrap(), Claim::WeekFull { frees_at: 1000 + WEEK });
        // A key that already has a name still gets it back.
        assert!(matches!(claim(&db, &[1; 32], "a", 1001, caps).await.unwrap(), Claim::Name { new: false, .. }));
        assert_eq!(new_this_week(&db, 1001).await.unwrap(), 3);
        // A week after the first three, there's room again.
        assert!(matches!(claim(&db, &[4; 32], "d", 1000 + WEEK, caps).await.unwrap(), Claim::Name { new: true, .. }));
    }

    #[tokio::test]
    async fn a_key_gets_one_name_and_claiming_again_gives_it_back() {
        let db = memory().await.unwrap();
        let Claim::Name { label, new: true } = claim(&db, &[1; 32], "a", 1000, day(5)).await.unwrap() else { panic!() };
        assert!(is_label(&label));
        assert_eq!(
            claim(&db, &[1; 32], "b", 1001, day(5)).await.unwrap(),
            Claim::Name { label: label.clone(), new: false }
        );
        assert_eq!(key_of(&db, &label).await.unwrap(), Some((vec![1; 32], None)));
        assert_eq!(key_of(&db, "aaaaaaaaaa").await.unwrap(), None);
    }

    #[tokio::test]
    async fn an_address_gets_its_days_names_then_waits() {
        let db = memory().await.unwrap();
        for i in 0..3u8 {
            assert!(matches!(claim(&db, &[i; 32], "a", 1000, day(3)).await.unwrap(), Claim::Name { new: true, .. }));
        }
        assert_eq!(claim(&db, &[9; 32], "a", 1000, day(3)).await.unwrap(), Claim::TooMany);
        assert!(matches!(claim(&db, &[9; 32], "other", 1000, day(3)).await.unwrap(), Claim::Name { .. }));
        assert!(
            matches!(claim(&db, &[8; 32], "a", 1000 + 86_401, day(3)).await.unwrap(), Claim::Name { .. }),
            "a day on"
        );
    }

    #[test]
    fn a_56_and_a_mapped_address_count_as_one_client_and_a_48_as_one_claimant() {
        let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
        assert_eq!(client_key(ip("2001:db8:1:2:aaaa::1")), client_key(ip("2001:db8:1:ff:ffff::9")));
        assert_ne!(client_key(ip("2001:db8:1:100::1")), client_key(ip("2001:db8:1:200::1")));
        assert_eq!(client_key(ip("::ffff:203.0.113.7")), ip("203.0.113.7"));
        let salt = [7u8; 32];
        assert_eq!(address_hash(&salt, ip("::ffff:203.0.113.7")), address_hash(&salt, ip("203.0.113.7")));
        assert_eq!(address_hash(&salt, ip("2001:db8:1:100::1")), address_hash(&salt, ip("2001:db8:1:ff00::1")));
        assert_ne!(address_hash(&salt, ip("2001:db8:1::1")), address_hash(&salt, ip("2001:db8:2::1")));
    }

    #[tokio::test]
    async fn clients_are_blocked_by_address_or_prefix() {
        let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
        let b = Blocked::parse("2001:db8:5::7/48").unwrap();
        assert_eq!(b.to_string(), "2001:db8:5::/48");
        assert!(b.contains(ip("2001:db8:5:ffff::1")) && !b.contains(ip("2001:db8:6::1")));
        let one = Blocked::parse("198.51.100.7").unwrap();
        assert!(one.contains(ip("::ffff:198.51.100.7")) && !one.contains(ip("198.51.100.8")));
        assert!(Blocked::parse("0.0.0.0/0").is_err(), "not the whole internet");
        assert!(Blocked::parse("::/0").is_err());
        let db = memory().await.unwrap();
        block_client(&db, b, "flooding", 1).await.unwrap();
        block_client(&db, one, "flooding", 1).await.unwrap();
        assert_eq!(blocked_clients(&db).await.unwrap().len(), 2);
        assert!(unblock_client(&db, one).await.unwrap());
        assert!(!unblock_client(&db, one).await.unwrap());
        assert_eq!(blocked_clients(&db).await.unwrap(), vec![b]);
    }

    #[tokio::test]
    async fn claims_racing_each_other_stay_within_the_day() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(dir.path()).await.unwrap();
        let tries = (0..20u8).map(|i| {
            let db = db.clone();
            tokio::spawn(async move { claim(&db, &[i; 32], "a", 1000, day(3)).await })
        });
        let mut new = 0;
        for t in tries {
            if let Ok(Ok(Claim::Name { new: true, .. })) = t.await {
                new += 1;
            }
        }
        assert_eq!(new, 3);
    }

    #[tokio::test]
    async fn blocking_sticks_through_claims_and_sweeps() {
        let db = memory().await.unwrap();
        let Claim::Name { label, .. } = claim(&db, &[1; 32], "a", 1000, day(5)).await.unwrap() else { panic!() };
        assert!(set_blocked(&db, &label, Some("phishing report")).await.unwrap());
        assert!(!set_blocked(&db, "nonesuch12", Some("x")).await.unwrap());
        assert_eq!(claim(&db, &[1; 32], "a", 1001, day(5)).await.unwrap(), Claim::Blocked("phishing report".into()));
        assert_eq!(blocked(&db).await.unwrap(), vec![label.clone()]);
        assert_eq!(sweep(&db, i64::MAX).await.unwrap(), 0);
        set_blocked(&db, &label, None).await.unwrap();
        assert_eq!(sweep(&db, 999).await.unwrap(), 0, "seen at 1000");
        touch(&db, &label, 5000).await.unwrap();
        assert_eq!(sweep(&db, 4999).await.unwrap(), 0);
        assert_eq!(sweep(&db, 5001).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn bytes_add_up_within_a_month_and_start_again_in_the_next() {
        let db = memory().await.unwrap();
        let Claim::Name { label, .. } = claim(&db, &[1; 32], "a", 1000, day(5)).await.unwrap() else { panic!() };
        assert_eq!(add_bytes(&db, &label, "2026-12", 10).await.unwrap(), 10);
        assert_eq!(add_bytes(&db, &label, "2026-12", 5).await.unwrap(), 15);
        assert_eq!(month_bytes(&db, &label, "2026-12").await.unwrap(), 15);
        assert_eq!(add_bytes(&db, &label, "2027-01", 3).await.unwrap(), 3);
        assert_eq!(month_bytes(&db, &label, "2026-12").await.unwrap(), 0);
    }

    #[test]
    fn labels_and_hashes() {
        let l = random_label();
        assert!(is_label(&l), "{l}");
        assert!(!is_label("short") && !is_label("ABCDEFGHIJ") && !is_label("abcdefghi1"));
        let ip = "203.0.113.7".parse().unwrap();
        assert_eq!(address_hash(b"s", ip), address_hash(b"s", ip));
        assert_ne!(address_hash(b"s", ip), address_hash(b"t", ip));
    }
}
