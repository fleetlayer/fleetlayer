//! Pictures for sessions' icons, fetched by the plane (sc-10224). An icon rule's `picture` (a logo's https address)
//! or `site` (a host whose icon to use) is fetched once, here, when the rule is set: https only, from a host name that
//! resolves to public addresses (checked at connect time, on every redirect), 1 MiB at most, then decoded and
//! re-encoded as a PNG of 256 pixels at most, which keeps none of the source's metadata. The rule then names the copy
//! (`/v1/icons/<hash>`), and the apps load it only from the plane, so an agent that set a picture learns nothing about
//! who views it, and can't show each viewer a different one. The source address is kept for the audit log and for
//! the agent that set the rule; it's never in the fleet.

use std::io::Cursor;
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};

use crate::App;
use crate::db::{DEFAULT_TENANT, Db, now_ms};

/// The most bytes read for one picture or one front page.
pub const MAX_BYTES: usize = 1024 * 1024;
/// The largest side of a stored icon, in pixels.
const SIDE: u32 = 256;
/// Fetches and decodes at once, across every caller: each decode may take up to 32 MiB.
static AT_ONCE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);
/// The longest one rule's fetching may take (a site tries up to 8 addresses).
const DEADLINE: Duration = Duration::from_secs(20);
/// Where the apps load a stored icon.
pub const PREFIX: &str = "/v1/icons/";

/// A resolver that keeps only public addresses: a host that resolves to the plane's own network (or loopback,
/// link-local and the rest, `peers::private`) is refused, however the name was reached (redirects included).
struct PublicOnly;

impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let all: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            let public: Vec<SocketAddr> = all.into_iter().filter(|a| !crate::peers::private(a.ip())).collect();
            if public.is_empty() {
                return Err(format!("{host} has no public address").into());
            }
            Ok(Box::new(public.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

fn http() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| {
        let redirects = reqwest::redirect::Policy::custom(|a| {
            if a.previous().len() >= 5 {
                a.error("more than 5 redirects")
            } else if crate::icon_rules::domain_url(a.url()) {
                a.follow()
            } else {
                a.error("a redirect to somewhere other than an https host name")
            }
        });
        reqwest::Client::builder()
            .dns_resolver(Arc::new(PublicOnly) as Arc<dyn reqwest::dns::Resolve>)
            .no_proxy()
            .https_only(true)
            .redirect(redirects)
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .user_agent("Fleetlayer icon fetcher")
            .build()
            .unwrap_or_default()
    })
}

/// The body of `url`, refused past [`MAX_BYTES`] (read as it arrives, so a lying length doesn't matter). Why a fetch
/// failed is logged here, not told to the caller: the plane's network is none of an agent's business.
async fn get_capped(url: &str) -> Result<(reqwest::Url, Vec<u8>), String> {
    let parsed =
        reqwest::Url::parse(url).ok().filter(|u| crate::icon_rules::picture(url) && crate::icon_rules::domain_url(u));
    let Some(parsed) = parsed else { return Err(format!("{url} isn't an https address of a host name")) };
    let failed = |e: reqwest::Error| {
        tracing::info!("icon fetch of {url} failed: {}", short(&e));
        format!("couldn't fetch {url}")
    };
    let mut r = http().get(parsed).send().await.map_err(failed)?;
    if !r.status().is_success() {
        return Err(format!("{url} answered {}", r.status()));
    }
    let at = r.url().clone();
    let mut body = Vec::new();
    while let Some(chunk) = r.chunk().await.map_err(failed)? {
        if body.len() + chunk.len() > MAX_BYTES {
            return Err(format!("{url} is larger than {} KiB", MAX_BYTES / 1024));
        }
        body.extend_from_slice(&chunk);
    }
    Ok((at, body))
}

/// The innermost reason a fetch failed.
fn short(e: &reqwest::Error) -> String {
    let mut s: &dyn std::error::Error = e;
    while let Some(next) = s.source() {
        s = next;
    }
    s.to_string()
}

/// [`reencode`] off the async workers.
async fn reencoded(bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    tokio::task::spawn_blocking(move || reencode(&bytes))
        .await
        .map_err(|e| format!("couldn't read the picture: {e}"))?
}

/// A picture's bytes as a fresh PNG, [`SIDE`] pixels at most: PNG, JPEG, GIF, WebP, ICO or BMP in, nothing of the
/// source kept but its pixels.
pub fn reencode(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.len() > MAX_BYTES {
        return Err(format!("the picture is larger than {} KiB", MAX_BYTES / 1024));
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| "the picture couldn't be read".to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().map_err(|_| "the picture isn't a PNG, JPEG, GIF, WebP, ICO or BMP".to_string())?;
    let img = if img.width() > SIDE || img.height() > SIDE { img.thumbnail(SIDE, SIDE) } else { img };
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img.to_rgba8())
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|e| format!("couldn't store the picture: {e}"))?;
    Ok(out.into_inner())
}

/// Fetch a picture and keep a copy: its hash.
pub async fn picture(db: &Db, tenant: &str, url: &str) -> Result<String, String> {
    let _turn = AT_ONCE.acquire().await.map_err(|e| e.to_string())?;
    let png = tokio::time::timeout(DEADLINE, async { reencoded(get_capped(url).await?.1).await })
        .await
        .map_err(|_| format!("fetching {url} took too long"))??;
    store(db, tenant, &png).await
}

/// A site's icon, found the way the phone app finds one (docs/guides/phone-app.md): the front page's `<link
/// rel="…icon…">` tags, PNG first, then the home-screen icon, then the largest; then the usual paths.
pub async fn site(db: &Db, tenant: &str, host: &str) -> Result<String, String> {
    let _turn = AT_ONCE.acquire().await.map_err(|e| e.to_string())?;
    let png = tokio::time::timeout(DEADLINE, async {
        let mut tried = Vec::new();
        if let Ok((at, page)) = get_capped(&format!("https://{host}/")).await {
            tried = links(&String::from_utf8_lossy(&page))
                .into_iter()
                .filter_map(|href| at.join(&href).ok().map(String::from))
                .collect();
        }
        tried.truncate(4);
        for p in ["/apple-touch-icon.png", "/favicon.png", "/favicon.ico"] {
            tried.push(format!("https://{host}{p}"));
        }
        for url in tried {
            if let Ok((_, bytes)) = get_capped(&url).await
                && let Ok(png) = reencoded(bytes).await
            {
                return Ok(png);
            }
        }
        Err(format!("couldn't find an icon {host} serves as a PNG, JPEG, GIF, WebP, ICO or BMP"))
    })
    .await
    .map_err(|_| format!("finding {host}'s icon took too long"))??;
    store(db, tenant, &png).await
}

/// The icons a page links, best first: PNG, then home-screen icons, then larger `sizes`; never SVG.
pub fn links(page: &str) -> Vec<String> {
    let mut found: Vec<(bool, bool, u32, String)> = Vec::new();
    let lower = page.to_ascii_lowercase();
    for (at, _) in lower.match_indices("<link") {
        let end = lower[at..].find('>').map_or(lower.len(), |e| at + e);
        let (tag, raw) = (&lower[at..end], &page[at..end]);
        let rel = attr(tag, tag, "rel").unwrap_or_default();
        let Some(href) = attr(tag, raw, "href") else { continue };
        if !rel.split_whitespace().any(|r| r.contains("icon")) || href.to_ascii_lowercase().contains(".svg") {
            continue;
        }
        let png =
            attr(tag, tag, "type").is_some_and(|t| t.contains("png")) || href.to_ascii_lowercase().contains(".png");
        let size =
            attr(tag, tag, "sizes").and_then(|s| s.split(['x', ' ']).next().and_then(|n| n.parse().ok())).unwrap_or(0);
        found.push((png, rel.contains("apple-touch-icon"), size, href.replace("&amp;", "&")));
    }
    found.sort_by_key(|f| std::cmp::Reverse((f.0, f.1, f.2)));
    found.into_iter().map(|f| f.3).collect()
}

/// An attribute's value in a tag. `lower` is the tag lowercased (ASCII, so the offsets match `raw`'s) to find the
/// name; the value is read from `raw`.
fn attr(lower: &str, raw: &str, name: &str) -> Option<String> {
    let mut from = 0;
    while let Some(i) = lower[from..].find(name).map(|i| from + i) {
        from = i + name.len();
        let after = lower[from..].trim_start();
        if !lower[..i].ends_with(|c: char| c.is_ascii_whitespace()) || !after.starts_with('=') {
            continue;
        }
        let at = lower.len() - after.len() + 1;
        let v = raw[at..].trim_start();
        let (body, end) = match v.chars().next() {
            Some(q @ ('"' | '\'')) => (&v[1..], v[1..].find(q)),
            _ => (v, v.find(|c: char| c.is_whitespace() || c == '>')),
        };
        return Some(body[..end.unwrap_or(body.len())].trim().to_string());
    }
    None
}

async fn store(db: &Db, tenant: &str, png: &[u8]) -> Result<String, String> {
    let hash = hex::encode(Sha256::digest(png));
    sqlx::query(
        "INSERT INTO icon_images (tenant, hash, png, created_at) VALUES (?, ?, ?, ?)
         ON CONFLICT (tenant, hash) DO UPDATE SET created_at = excluded.created_at",
    )
    .bind(tenant)
    .bind(&hash)
    .bind(png)
    .bind(now_ms())
    .execute(db)
    .await
    .map_err(|e| format!("couldn't store the picture: {e}"))?;
    Ok(hash)
}

/// Drop the copies no rule names any more, once they're 10 minutes old: one being set right now isn't named yet.
pub async fn forget_unused(db: &Db, tenant: &str) -> anyhow::Result<()> {
    sqlx::query(
        "DELETE FROM icon_images WHERE tenant = ?1 AND created_at < ?2 AND hash NOT IN
         (SELECT image FROM icon_rules WHERE tenant = ?1 AND image IS NOT NULL)",
    )
    .bind(tenant)
    .bind(now_ms() - 10 * 60 * 1000)
    .execute(db)
    .await?;
    Ok(())
}

/// `GET /v1/icons/<hash>`: a stored icon, for anyone whose fleet has a session showing it.
pub async fn get(State(app): State<Arc<App>>, headers: HeaderMap, Path(hash): Path<String>) -> Response {
    match serve(&app, &headers, &hash).await {
        Ok(png) => (
            [(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "private, max-age=31536000, immutable")],
            png,
        )
            .into_response(),
        Err(e) => e.into_response(),
    }
}

async fn serve(app: &App, headers: &HeaderMap, hash: &str) -> Result<Vec<u8>, (StatusCode, String)> {
    let gone = || (StatusCode::NOT_FOUND, "no such icon".to_string());
    if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) {
        return Err(gone());
    }
    let fleet = match crate::devices::of(app, headers).await? {
        Some(device) => crate::devices::fleet_for(app, &device, None)
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?,
        None => crate::devices::fleet_of(app, headers).await?,
    };
    // Only a session's own icon counts: any other text in the fleet (a tab's name) is no one's permission.
    let wanted = format!("{PREFIX}{hash}");
    let shown = fleet["sessions"].as_array().into_iter().flatten().any(|s| s["icon"]["picture"] == wanted.as_str());
    if !shown {
        return Err(gone());
    }
    let png: Option<Vec<u8>> = sqlx::query_scalar("SELECT png FROM icon_images WHERE tenant = ? AND hash = ?")
        .bind(DEFAULT_TENANT)
        .bind(hash)
        .fetch_optional(&app.db)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    png.ok_or_else(gone)
}

#[cfg(test)]
#[path = "icon_images_tests.rs"]
mod tests;
