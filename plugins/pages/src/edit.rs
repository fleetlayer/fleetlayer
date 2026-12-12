//! Changing a page from the browser (`docs/plugins/pages.md`, "Editing" and "History"): its history, Restore, and the
//! editor's requests.
//!
//! - **Who may change a page:** its space's owner, and anyone else the policy lets `write` on `page:<space>/<folder>`
//!   (asked of the control plane each time, which audits it; a share with a person can grant it for one page). A
//!   change needs a person, never the login key: the history and the page's agent are told who made it.
//! - **Requests** carry the page's edit token (from the sign-in's cookie, as the chat's and the share pane's do) and
//!   come from this site.
//! - **Files** are written without following links (`openat` part by part), a whole file at a time (written beside
//!   it, then renamed over it).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use axum::extract::Path as UrlPath;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::auth::{self, Viewer};
use crate::history::{self, History, Version};
use crate::render::{self, Kind};
use crate::space::{self, SpaceConfig};
use crate::web::{self, App, Crumb, Ctx, esc, json_error, url_seg};

/// The token the editor and History send with their requests (see the chat's token).
pub fn edit_token(sid: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(&Sha256::digest(format!("fleetlayer-pages-edit:{sid}").as_bytes())[..16])
}

/// The attributes on a page's `<body>` for its History link, and for editing when it's a Markdown page and the viewer
/// is a person (whether they may is asked when they start).
pub fn attrs(app: &App, v: &Viewer, headers: &HeaderMap, space: &str, folder: &str, kind: Kind) -> String {
    if app.history.is_none() {
        return String::new();
    }
    let mut s = format!(r#" data-history="/_/history/{}/{}/""#, url_seg(space), url_seg(folder));
    if v.person.is_some()
        && kind == Kind::Markdown
        && let Some(sid) = auth::session_id(headers)
    {
        s.push_str(&format!(r#" data-edit="{}/{}" data-edit-token="{}""#, esc(space), esc(folder), edit_token(&sid)));
    }
    s
}

/// Whether `p` may change the page: the space's owner, or `write` on it from the policy (which may ask the person
/// whose space it is, and audits it). The refusal, in words for the person, otherwise.
pub async fn may_edit(app: &App, p: &auth::Person, space: &str, folder: &str) -> Result<(), String> {
    let cfg = app.spaces.get(space).ok_or("no such page")?;
    let owner = cfg.owner.as_deref().and_then(|o| o.strip_prefix("person:"));
    let same_tenant = cfg.tenant.as_deref().is_none_or(|t| t == p.tenant);
    if same_tenant && owner.is_some() && owner == p.handle.as_deref() {
        return Ok(());
    }
    let ask = fleetlayer_protocol::link::AccessCheck {
        tenant: p.tenant.clone(),
        who: p.sub.clone(),
        can: "write".into(),
        to: format!("page:{space}/{folder}"),
        peek: false,
        why: Some(format!("Change {space}/{folder} from the browser")),
    };
    match app.auth.ask(ask).await {
        Ok(d) if d.allowed => Ok(()),
        Ok(d) if d.pending.is_some() => Err(format!("This waits for approval: {}", d.reason)),
        Ok(_) => Err("You may read this page but not change it.".into()),
        Err(e) => Err(format!("Your access can't be checked right now ({e}).")),
    }
}

/// A change request's person and space, once it came from the page with its token, the page is a real folder, and
/// they may change it.
#[allow(
    clippy::result_large_err,
    reason = "an axum Response as the error, built once per request and returned at once, never stored"
)]
pub async fn gate<'a>(
    app: &'a App,
    headers: &HeaderMap,
    space: &str,
    folder: &str,
) -> Result<(auth::Person, &'a SpaceConfig, Arc<History>), Response> {
    let Some(v) = app.auth.viewer(headers).await else {
        return Err(json_error(StatusCode::UNAUTHORIZED, "sign in again"));
    };
    let Some(person) = v.person.clone() else {
        return Err(json_error(StatusCode::FORBIDDEN, "changing a page needs you signed in as yourself"));
    };
    if !web::same_site_with(app, headers, "x-pages-edit", edit_token) {
        return Err(json_error(StatusCode::FORBIDDEN, "this request didn't come from the page"));
    }
    let Some(history) = app.history.clone() else {
        return Err(json_error(StatusCode::SERVICE_UNAVAILABLE, "this service can't keep pages' history"));
    };
    let Some(cfg) = app.spaces.get(space).filter(|_| space::valid_folder(folder)) else {
        return Err(json_error(StatusCode::NOT_FOUND, "no such page"));
    };
    match app.auth.may(&v, &format!("page:{space}/{folder}")).await {
        auth::Access::Yes => {}
        auth::Access::No => return Err(json_error(StatusCode::NOT_FOUND, "no such page")),
        auth::Access::CantTell(_) => {
            return Err(json_error(StatusCode::SERVICE_UNAVAILABLE, "your access can't be checked right now"));
        }
    }
    // The page's own folder, not a link to one.
    if !std::fs::symlink_metadata(cfg.dir.join(folder)).is_ok_and(|m| m.is_dir()) {
        return Err(json_error(StatusCode::NOT_FOUND, "no such page"));
    }
    if let Err(e) = may_edit(app, &person, space, folder).await {
        return Err(json_error(StatusCode::FORBIDDEN, &e));
    }
    Ok((person, cfg, history))
}

/// `person:<handle>` (or the person's ID) for the history.
pub fn who(p: &auth::Person) -> String {
    format!("person:{}", p.handle.clone().unwrap_or_else(|| p.sub.clone()))
}

// ------------------------------------------------------------ files

/// Writes `data` as `rel` under `root` without following any link, creating folders on the way: written beside it,
/// then renamed over it (`replace`), or put there only if nothing is (`!replace`: refused when it exists).
pub fn write_beneath(root: &Path, rel: &str, data: &[u8], replace: bool) -> std::io::Result<()> {
    use rustix::fs::{AtFlags, Mode, OFlags, linkat, mkdirat, open, openat, renameat, unlinkat};
    let relp = Path::new(rel);
    if !render::servable(relp) {
        return Err(std::io::Error::other(format!("{rel} isn't a page's file")));
    }
    let parts: Vec<_> = relp.components().map(|c| c.as_os_str().to_owned()).collect();
    let (name, dirs) = parts.split_last().ok_or_else(|| std::io::Error::other("no file name"))?;
    let dirflags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut dir = open(root, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
    for part in dirs {
        dir = match openat(&dir, part, dirflags, Mode::empty()) {
            Ok(d) => d,
            Err(rustix::io::Errno::NOENT) => {
                mkdirat(&dir, part, Mode::from_raw_mode(0o755))?;
                openat(&dir, part, dirflags, Mode::empty())?
            }
            Err(e) => return Err(e.into()),
        };
    }
    let tmp = format!(".{}.{}.tmp", name.to_string_lossy(), &crate::oidc::new_id()[..12]);
    let fd = openat(
        &dir,
        tmp.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o644),
    )?;
    let mut f = std::fs::File::from(fd);
    let written = std::io::Write::write_all(&mut f, data).and_then(|()| f.sync_all());
    let placed = written.and_then(|()| {
        if replace {
            renameat(&dir, tmp.as_str(), &dir, name.as_os_str()).map_err(Into::into)
        } else {
            linkat(&dir, tmp.as_str(), &dir, name.as_os_str(), AtFlags::empty()).map_err(Into::into)
        }
    });
    if !replace || placed.is_err() {
        let _ = unlinkat(&dir, tmp.as_str(), AtFlags::empty());
    }
    placed
}

/// Removes the file `rel` under `root` without following any link (a link itself is removed, never its target).
pub fn remove_beneath(root: &Path, rel: &str) -> std::io::Result<()> {
    use rustix::fs::{AtFlags, Mode, OFlags, open, openat, unlinkat};
    let relp = Path::new(rel);
    if !render::servable(relp) {
        return Err(std::io::Error::other(format!("{rel} isn't a page's file")));
    }
    let parts: Vec<_> = relp.components().map(|c| c.as_os_str().to_owned()).collect();
    let (name, dirs) = parts.split_last().ok_or_else(|| std::io::Error::other("no file name"))?;
    let mut dir = open(root, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
    for part in dirs {
        dir =
            openat(&dir, part, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?;
    }
    unlinkat(&dir, name.as_os_str(), AtFlags::empty()).map_err(Into::into)
}

/// Puts a page's folder back as version `v` held it: its files written, files it didn't have removed. Files too big
/// to have been kept are left as they are.
pub fn restore_files(
    history: &History,
    root: &Path,
    folder: &str,
    v: &Version,
    now: &BTreeMap<String, String>,
) -> std::io::Result<()> {
    for (path, h) in &v.files {
        if now.get(path) == Some(h) {
            continue;
        }
        let data =
            history.get(h).ok_or_else(|| std::io::Error::other(format!("{path} of version {} is missing", v.n)))?;
        write_beneath(root, &format!("{folder}/{path}"), &data, true)?;
    }
    for path in now.keys().filter(|p| !v.files.contains_key(*p) && !v.skipped.contains(p)) {
        remove_beneath(root, &format!("{folder}/{path}"))?;
    }
    Ok(())
}

// ------------------------------------------------------------ the History view

/// How a version's maker reads.
fn by(v: &Version) -> String {
    let (who, restored) = match v.who.split_once(" restore:") {
        Some((w, n)) => (w, Some(n)),
        None => (v.who.as_str(), None),
    };
    let mut s = match who.strip_prefix("person:") {
        Some(p) => p.to_string(),
        None if v.n == 1 => "first kept".to_string(),
        None => match &v.agent {
            Some(a) => format!("changed on disk, likely by {a}"),
            None => "changed on disk".to_string(),
        },
    };
    if let Some(n) = restored {
        s.push_str(&format!(", restoring version {n}"));
    }
    s
}

/// What changed between two versions' files, in a few words.
fn changes(before: Option<&Version>, v: &Version) -> String {
    let empty = BTreeMap::new();
    let old = before.map_or(&empty, |b| &b.files);
    if v.files.is_empty() {
        return "removed".into();
    }
    if before.is_none() {
        return count(v.files.len(), "file");
    }
    let mut out = vec![];
    if old.get("index.md") != v.files.get("index.md") && v.files.contains_key("index.md") {
        out.push("text changed".to_string());
    }
    let others = |f: &dyn Fn(&String) -> bool| {
        v.files
            .keys()
            .chain(old.keys())
            .filter(|p| *p != "index.md")
            .filter(|p| f(p))
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    };
    let added = others(&|p| !old.contains_key(p) && v.files.contains_key(p));
    let removed = others(&|p| old.contains_key(p) && !v.files.contains_key(p));
    let changed = others(&|p| old.get(p).is_some_and(|h| v.files.get(p).is_some_and(|n| n != h)));
    for (n, what) in [(added, "added"), (changed, "changed"), (removed, "removed")] {
        if n > 0 {
            out.push(format!("{} {what}", count(n, "file")));
        }
    }
    if out.is_empty() { "no change to its files".into() } else { out.join(", ") }
}

fn count(n: usize, what: &str) -> String {
    if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") }
}

fn when(at: &str) -> String {
    at.parse::<jiff::Timestamp>()
        .map(|t| t.strftime("%-d %b %Y, %H:%M UTC").to_string())
        .unwrap_or_else(|_| at.to_string())
}

/// The diff of two texts, as lines marked added and removed, with three lines of context around each change.
pub fn diff_html(old: &str, new: &str) -> String {
    let d = similar::TextDiff::from_lines(old, new);
    let mut s = String::from(r#"<pre class="diff">"#);
    for (i, group) in d.grouped_ops(3).iter().enumerate() {
        if i > 0 {
            s.push_str(r#"<span class="diff-gap">⋯</span>"#);
        }
        for op in group {
            for c in d.iter_changes(op) {
                let (class, mark) = match c.tag() {
                    similar::ChangeTag::Delete => ("diff-del", "−"),
                    similar::ChangeTag::Insert => ("diff-add", "+"),
                    similar::ChangeTag::Equal => ("diff-eq", " "),
                };
                let line = c.value().trim_end_matches('\n');
                s.push_str(&format!(
                    r#"<span class="{class}"><span class="diff-mark" aria-hidden="true">{mark}</span>{}</span>"#,
                    esc(line)
                ));
            }
        }
    }
    s.push_str("</pre>");
    s
}

/// The page's text in version `v` (empty when it had none).
fn text_of(history: &History, v: Option<&Version>) -> String {
    v.and_then(|v| v.files.get("index.md"))
        .and_then(|h| history.get(h))
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
}

/// The page's title now, for the crumbs.
fn title_of(cfg: &SpaceConfig, folder: &str) -> String {
    render::page(&cfg.dir, Path::new(folder)).title.unwrap_or_else(|| folder.to_string())
}

/// `GET /_/history/<space>/<folder>/`: every version, newest first.
pub async fn history_page(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((name, folder)): UrlPath<(String, String)>,
) -> Response {
    let v = match web::viewer(&app, &headers, &format!("/_/history/{name}/{folder}/")).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let cfg =
        match web::readable(&app, &v, &name, &format!("page:{name}/{folder}"), "There's no page by that name.").await {
            Ok(c) => c,
            Err(r) => return r,
        };
    let Some(history) = app.history.clone().filter(|_| space::valid_folder(&folder)) else {
        return web::not_found("There's no history for that page.");
    };
    let (n2, f2) = (name.clone(), folder.clone());
    let h2 = history.clone();
    let (versions, size) =
        tokio::task::spawn_blocking(move || (h2.versions(&n2, &f2), h2.size(&n2))).await.unwrap_or_default();
    if versions.is_empty() {
        return web::not_found(
            "There's no history for that page yet: it's kept from the first time the service sees it.",
        );
    }
    let mut rows = String::new();
    for (i, ver) in versions.iter().enumerate().rev() {
        let before = i.checked_sub(1).map(|j| &versions[j]);
        rows.push_str(&format!(
            r#"<li class="version"><a class="version-link" href="{n}/"><span class="version-n mono">#{num}</span><span class="version-when">{when}</span><span class="version-who">{who}</span><span class="version-what">{what}</span></a></li>"#,
            n = ver.n,
            num = ver.n,
            when = esc(&when(&ver.at)),
            who = esc(&by(ver)),
            what = esc(&changes(before, ver)),
        ));
    }
    let title = title_of(cfg, &folder);
    let body = format!(
        r#"<main class="wrap"><article class="doc"><header class="doc-head"><h1>History</h1><p class="lead">Every version of “{t}” the service has kept, newest first. Restoring one makes a new version, so nothing is lost.</p><p class="meta">This space's history takes {size}.</p></header><ol class="versions">{rows}</ol></article></main>"#,
        t = esc(&title),
        size = esc(&history::human_size(size)),
    );
    let crumbs = crumbs(cfg, &name, &folder, &title, None);
    web::html_page(StatusCode::OK, web::layout(&format!("History of {title} · Pages"), &crumbs, &body, None, true))
}

fn crumbs(cfg: &SpaceConfig, name: &str, folder: &str, title: &str, version: Option<u64>) -> Vec<Crumb> {
    let mut c = vec![
        Crumb {
            label: cfg.title.clone().unwrap_or_else(|| name.to_string()),
            href: Some(format!("/{}/", url_seg(name))),
        },
        Crumb { label: title.to_string(), href: Some(format!("/{}/{}/", url_seg(name), url_seg(folder))) },
    ];
    match version {
        // The list's own crumb is where you are; a version's links back to it.
        None => c.push(Crumb { label: "History".into(), href: None }),
        Some(n) => {
            let history = format!("/_/history/{}/{}/", url_seg(name), url_seg(folder));
            c.push(Crumb { label: "History".into(), href: Some(history) });
            c.push(Crumb { label: format!("Version {n}"), href: None });
        }
    }
    c
}

/// `GET /_/history/<space>/<folder>/<n>/`: one version: what changed from the one before, and Restore.
pub async fn version_page(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((name, folder, n)): UrlPath<(String, String, u64)>,
) -> Response {
    let v = match web::viewer(&app, &headers, &format!("/_/history/{name}/{folder}/{n}/")).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let cfg =
        match web::readable(&app, &v, &name, &format!("page:{name}/{folder}"), "There's no page by that name.").await {
            Ok(c) => c,
            Err(r) => return r,
        };
    let Some(history) = app.history.clone().filter(|_| space::valid_folder(&folder)) else {
        return web::not_found("There's no history for that page.");
    };
    let (n2, f2, h2) = (name.clone(), folder.clone(), history.clone());
    let versions = tokio::task::spawn_blocking(move || h2.versions(&n2, &f2)).await.unwrap_or_default();
    let Some(i) = versions.iter().position(|x| x.n == n) else {
        return web::not_found("There's no such version of that page.");
    };
    let (ver, before) = (&versions[i], i.checked_sub(1).map(|j| &versions[j]));
    let (old, new) = (text_of(&history, before), text_of(&history, Some(ver)));
    let text =
        if old == new { r#"<p class="hint">The text didn't change.</p>"#.to_string() } else { diff_html(&old, &new) };
    let mut files = String::new();
    let empty = BTreeMap::new();
    let prev = before.map_or(&empty, |b| &b.files);
    for p in ver.files.keys().chain(prev.keys()).collect::<std::collections::BTreeSet<_>>() {
        let state = match (prev.get(p), ver.files.get(p)) {
            (None, Some(_)) => "added",
            (Some(_), None) => "removed",
            (Some(a), Some(b)) if a != b => "changed",
            _ => continue,
        };
        files.push_str(&format!(r#"<li><span class="mono">{}</span> {state}</li>"#, esc(p)));
    }
    if !files.is_empty() {
        files = format!(r#"<h2>Files</h2><ul class="version-files">{files}</ul>"#);
    }
    let latest = i + 1 == versions.len();
    let restore = if latest || v.person.is_none() {
        String::new()
    } else {
        let token = auth::session_id(&headers).map(|sid| edit_token(&sid)).unwrap_or_default();
        format!(
            r#"<div class="version-actions"><button class="btn btn-primary" type="button" id="restore" data-restore="/_/history/{s}/{f}/{n}/restore" data-edit-token="{token}">Restore this version</button><p class="hint" id="restore-note">The page goes back to how it was here. That's a new version, so this can be undone too.</p></div>"#,
            s = url_seg(&name),
            f = url_seg(&folder),
        )
    };
    let title = title_of(cfg, &folder);
    let body = format!(
        r#"<main class="wrap"><article class="doc"><header class="doc-head"><h1>Version {n}</h1><p class="meta">{when}<span aria-hidden="true">·</span>{who}<span aria-hidden="true">·</span>{what}</p></header>{restore}<h2>Text</h2>{text}{files}</article></main>"#,
        when = esc(&when(&ver.at)),
        who = esc(&by(ver)),
        what = esc(&changes(before, ver)),
    );
    let crumbs = crumbs(cfg, &name, &folder, &title, Some(n));
    web::html_page(StatusCode::OK, web::layout(&format!("Version {n} of {title} · Pages"), &crumbs, &body, None, true))
}

/// `POST /_/history/<space>/<folder>/<n>/restore`: the page goes back to version `n`, as a new version.
pub async fn restore(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((name, folder, n)): UrlPath<(String, String, u64)>,
) -> Response {
    let (person, cfg, history) = match gate(&app, &headers, &name, &folder).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    let (root, who) = (cfg.dir.clone(), format!("{} restore:{n}", who(&person)));
    let done = tokio::task::spawn_blocking(move || -> Result<Option<u64>, String> {
        let dir = root.join(&folder);
        history.catch_up(&name, &folder, &dir).map_err(|e| e.to_string())?;
        let versions = history.versions(&name, &folder);
        let v = versions.iter().find(|v| v.n == n).ok_or("there's no such version")?;
        let now = versions.last().map(|l| l.files.clone()).unwrap_or_default();
        restore_files(&history, &root, &folder, v, &now).map_err(|e| format!("restoring: {e}"))?;
        history.record(&name, &folder, &dir, &who).map_err(|e| e.to_string())
    })
    .await;
    match done {
        Ok(Ok(v)) => axum::Json(json!({"version": v})).into_response(),
        Ok(Err(e)) => json_error(StatusCode::CONFLICT, &e),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

// ------------------------------------------------------------ editing

/// An editor stopped beating this long ago is taken as closed (the tab shut, the phone asleep): its page's agent is
/// told the person stopped editing.
pub const LAPSE: std::time::Duration = std::time::Duration::from_secs(120);
/// The longest text a save or preview takes.
const MAX_TEXT: usize = render::MAX_SOURCE as usize;
/// The biggest picture a person may paste or drop.
pub const MAX_PICTURE: usize = 10 << 20;
/// A save's diff goes to the page's agent in the message up to this long; past it, the agent is told to read the page.
const DIFF_IN_MESSAGE: usize = 4000;

/// One person editing one page.
struct Editor {
    person: auth::Person,
    beat: std::time::Instant,
}

/// Who is editing which page, by (space, folder, person's ID).
#[derive(Default)]
pub struct Editing(std::sync::Mutex<std::collections::HashMap<(String, String, String), Editor>>);

impl Editing {
    /// Notes `p` editing the page (or beating); true when they just started.
    fn beat(&self, space: &str, folder: &str, p: &auth::Person) -> bool {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let key = (space.to_string(), folder.to_string(), p.sub.clone());
        let new = !m.contains_key(&key);
        m.insert(key, Editor { person: p.clone(), beat: std::time::Instant::now() });
        new
    }

    /// Ends `p`'s editing of the page: whether they were.
    fn end(&self, space: &str, folder: &str, p: &auth::Person) -> bool {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        m.remove(&(space.to_string(), folder.to_string(), p.sub.clone())).is_some()
    }

    /// Others editing the page now: their names.
    fn others(&self, space: &str, folder: &str, p: &auth::Person) -> Vec<String> {
        let m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        m.iter()
            .filter(|((s, f, sub), _)| s == space && f == folder && *sub != p.sub)
            .map(|(_, e)| name(&e.person))
            .collect()
    }

    /// The editors that stopped beating, removed: (space, folder, person).
    fn lapsed(&self) -> Vec<(String, String, auth::Person)> {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let gone: Vec<_> = m.iter().filter(|(_, e)| e.beat.elapsed() >= LAPSE).map(|(k, _)| k.clone()).collect();
        gone.into_iter().filter_map(|k| m.remove(&k).map(|e| (k.0, k.1, e.person))).collect()
    }
}

/// Run every 30 seconds: tells the agents of pages whose editor went away that the person stopped editing.
pub async fn sweep_lapsed(app: &App) {
    for (space, folder, person) in app.editing.lapsed() {
        tell_agent(
            app,
            &person,
            &space,
            &folder,
            "I stopped editing this page in the browser, without saving: nothing changed.",
        )
        .await;
    }
}

/// A person's name as others read it.
fn name(p: &auth::Person) -> String {
    p.name.clone().or_else(|| p.handle.clone()).unwrap_or_else(|| "Someone".into())
}

/// Says `text` to the page's agent as the person, through the page's chat (it shows there too), when the page names
/// an agent the chat believes and the person may ask it. Nothing otherwise: editing never depends on it.
async fn tell_agent(app: &App, person: &auth::Person, space: &str, folder: &str, text: &str) {
    let (Some(chat), Some(cfg)) = (app.chat.clone(), app.spaces.get(space)) else { return };
    let page = render::page(&cfg.dir, Path::new(folder));
    if page.front.chat_off {
        return;
    }
    let Some(session) = chat.claimed(space, folder, &page.front) else { return };
    if !chat.believed(&app.auth, cfg, space, folder, &session).await.unwrap_or(false) {
        return;
    }
    let may = match chat.may_attach(&app.auth, person, &session.address).await {
        Ok(true) => true,
        Ok(false) => chat.chat_shared(person, space, folder, &session.address).await,
        Err(_) => false,
    };
    if !may {
        return;
    }
    let from = person.handle.as_ref().map_or_else(|| person.sub.clone(), |h| format!("person:{h}"));
    let untrusted = cfg.untrusted || session.pusher_untrusted;
    if let Err(e) = chat
        .send(
            space,
            folder,
            from,
            person.sub.clone(),
            person.tenant.clone(),
            &session,
            text.to_string(),
            crate::chat::About::Page,
            untrusted,
            vec![],
        )
        .await
    {
        tracing::warn!("telling {}'s agent about an edit: {e}", format!("{space}/{folder}"));
    }
}

/// What a save tells the page's agent: the change as a unified diff in a JSON string (one line, so it can't pass for
/// lines of its own), or, when long, how much changed.
pub fn saved_message(old: &str, new: &str, version: Option<u64>) -> String {
    let v = version.map(|n| format!(" (version {n} in its history)")).unwrap_or_default();
    let diff = similar::TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(2)
        .header("index.md", "index.md")
        .to_string();
    if diff.len() <= DIFF_IN_MESSAGE {
        format!(
            "I saved my edits to this page{v}. What changed in index.md, as a unified diff in a JSON string: {}",
            serde_json::to_string(&diff).unwrap_or_default()
        )
    } else {
        let n = diff
            .lines()
            .filter(|l| (l.starts_with('+') || l.starts_with('-')) && !l.starts_with("+++") && !l.starts_with("---"))
            .count();
        format!(
            "I saved my edits to this page{v}: {n} lines of index.md changed, too many to show here. Read index.md again before changing it."
        )
    }
}

/// The page's Markdown now, and its hash.
fn current(cfg: &SpaceConfig, folder: &str) -> Option<(String, String)> {
    let text = space::read_beneath(&cfg.dir, &format!("{folder}/index.md"), render::MAX_SOURCE)?;
    let h = history::hash(text.as_bytes());
    Some((text, h))
}

/// A lighter check for the editor's frequent requests (preview, beat, the agent's change): a person, the page's
/// token, and reading the page. Changing it ([`gate`]) is asked when they start and when they save.
#[allow(
    clippy::result_large_err,
    reason = "an axum Response as the error, built once per request and returned at once, never stored"
)]
async fn reader<'a>(
    app: &'a App,
    headers: &HeaderMap,
    space: &str,
    folder: &str,
) -> Result<(auth::Person, &'a SpaceConfig, Arc<History>), Response> {
    let Some(v) = app.auth.viewer(headers).await else {
        return Err(json_error(StatusCode::UNAUTHORIZED, "sign in again"));
    };
    let Some(person) = v.person.clone() else {
        return Err(json_error(StatusCode::FORBIDDEN, "changing a page needs you signed in as yourself"));
    };
    if !web::same_site_with(app, headers, "x-pages-edit", edit_token) {
        return Err(json_error(StatusCode::FORBIDDEN, "this request didn't come from the page"));
    }
    let Some(history) = app.history.clone() else {
        return Err(json_error(StatusCode::SERVICE_UNAVAILABLE, "this service can't keep pages' history"));
    };
    let Some(cfg) = app.spaces.get(space).filter(|_| space::valid_folder(folder)) else {
        return Err(json_error(StatusCode::NOT_FOUND, "no such page"));
    };
    match app.auth.may(&v, &format!("page:{space}/{folder}")).await {
        auth::Access::Yes => Ok((person, cfg, history)),
        auth::Access::No => Err(json_error(StatusCode::NOT_FOUND, "no such page")),
        auth::Access::CantTell(_) => {
            Err(json_error(StatusCode::SERVICE_UNAVAILABLE, "your access can't be checked right now"))
        }
    }
}

#[derive(serde::Deserialize)]
pub struct Draft {
    #[serde(default)]
    text: String,
    #[serde(default)]
    base: String,
}

/// `POST /_/edit/<space>/<folder>/start`: may they change it, and the text to start from. The page's agent is told.
pub async fn start(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
) -> Response {
    let (person, cfg, history) = match gate(&app, &headers, &space, &folder).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    let Some((text, base)) = current(cfg, &folder) else {
        return json_error(StatusCode::NOT_FOUND, "only a page with an index.md can be changed here");
    };
    // The version they start from is kept, so a merge can find it.
    let (root, s2, f2) = (cfg.dir.clone(), space.clone(), folder.clone());
    if let Ok(Err(e)) = tokio::task::spawn_blocking(move || history.catch_up(&s2, &f2, &root.join(&f2))).await {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("keeping the page's history: {e}"));
    }
    let others = app.editing.others(&space, &folder, &person);
    if app.editing.beat(&space, &folder, &person) {
        tell_agent(&app, &person, &space, &folder, "I've started editing this page in the browser. Please don't change it until I save or stop; if you must, I'll be shown your change to merge.").await;
    }
    axum::Json(json!({"text": text, "base": base, "others": others, "lapse": LAPSE.as_secs()})).into_response()
}

/// `POST /_/edit/<space>/<folder>/preview` `{text}`: the draft as the page would show it, each block with its byte
/// range in the draft (`data-src`).
pub async fn preview(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
    axum::Json(d): axum::Json<Draft>,
) -> Response {
    let (_, cfg, _) = match reader(&app, &headers, &space, &folder).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    if d.text.len() > MAX_TEXT {
        return json_error(StatusCode::PAYLOAD_TOO_LARGE, "that's longer than a page may be");
    }
    let r = render::markdown(&d.text, &cfg.dir, Path::new(&folder));
    let html = web::page_content(&space, &folder, &r, space::folder_date(&folder).unwrap_or_default(), "");
    axum::Json(json!({"html": html})).into_response()
}

/// `POST /_/edit/<space>/<folder>/beat` `{base}`: they're still editing; whether the page changed under them.
pub async fn beat(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
    axum::Json(d): axum::Json<Draft>,
) -> Response {
    let (person, cfg, _) = match reader(&app, &headers, &space, &folder).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    app.editing.beat(&space, &folder, &person);
    let now = current(cfg, &folder).map(|(_, h)| h).unwrap_or_default();
    axum::Json(json!({"base": now, "changed": now != d.base, "others": app.editing.others(&space, &folder, &person)}))
        .into_response()
}

/// `POST /_/edit/<space>/<folder>/theirs` `{base}`: what changed on disk since `base` (the agent's edit), as a diff.
/// A POST, as every editor request is: a browser sends no Origin with a same-origin GET.
pub async fn theirs(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
    axum::Json(q): axum::Json<Draft>,
) -> Response {
    let (_, cfg, history) = match reader(&app, &headers, &space, &folder).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    let Some((now, h)) = current(cfg, &folder) else {
        return json_error(StatusCode::NOT_FOUND, "the page has no index.md now");
    };
    let Some(old) = history.get(&q.base) else {
        return json_error(StatusCode::CONFLICT, "the version you started from isn't kept");
    };
    let by = app.likely_writer(&space, &folder);
    axum::Json(json!({"base": h, "diff": diff_html(&String::from_utf8_lossy(&old), &now), "by": by})).into_response()
}

/// `POST /_/edit/<space>/<folder>/merge` `{base, text}`: the person's draft merged with what changed on disk since
/// `base`; conflicts marked in the text.
pub async fn merge(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
    axum::Json(d): axum::Json<Draft>,
) -> Response {
    let (_, cfg, history) = match reader(&app, &headers, &space, &folder).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    if d.text.len() > MAX_TEXT {
        return json_error(StatusCode::PAYLOAD_TOO_LARGE, "that's longer than a page may be");
    }
    let Some((now, h)) = current(cfg, &folder) else {
        return json_error(StatusCode::NOT_FOUND, "the page has no index.md now");
    };
    let Some(old) = history.get(&d.base) else {
        return json_error(StatusCode::CONFLICT, "the version you started from isn't kept");
    };
    let (text, conflicts) = merge3(&String::from_utf8_lossy(&old), &d.text, &now);
    axum::Json(json!({"text": text, "base": h, "conflicts": conflicts})).into_response()
}

/// A three-way merge: the person's draft and the file now, from the text both started at. The merged text and how many
/// conflicts it marks (`<<<<<<< yours` … `>>>>>>> the page's`).
pub fn merge3(base: &str, mine: &str, theirs: &str) -> (String, usize) {
    match diffy::merge(base, mine, theirs) {
        Ok(t) => (t, 0),
        Err(t) => {
            let t = t.replace("<<<<<<< ours", "<<<<<<< yours").replace(">>>>>>> theirs", ">>>>>>> the page's");
            let n = t.lines().filter(|l| l.starts_with("<<<<<<< ")).count();
            (t, n)
        }
    }
}

/// `POST /_/edit/<space>/<folder>/save` `{base, text}`: writes the page, refused (409, with the page's hash now)
/// when it changed since `base`. A version in its history as the person; the page's agent is told what changed.
pub async fn save(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
    axum::Json(d): axum::Json<Draft>,
) -> Response {
    let (person, cfg, history) = match gate(&app, &headers, &space, &folder).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    if d.text.len() > MAX_TEXT {
        return json_error(StatusCode::PAYLOAD_TOO_LARGE, "that's longer than a page may be");
    }
    let Some((old, now)) = current(cfg, &folder) else {
        return json_error(StatusCode::NOT_FOUND, "the page has no index.md now");
    };
    if now != d.base {
        return (
            StatusCode::CONFLICT,
            axum::Json(json!({"error": "the page changed since you started: merge the change first", "base": now})),
        )
            .into_response();
    }
    let (root, s2, f2, text, who) = (cfg.dir.clone(), space.clone(), folder.clone(), d.text.clone(), who(&person));
    let done = tokio::task::spawn_blocking(move || -> std::io::Result<Option<u64>> {
        let dir = root.join(&f2);
        history.catch_up(&s2, &f2, &dir)?;
        write_beneath(&root, &format!("{f2}/index.md"), text.as_bytes(), true)?;
        history.record(&s2, &f2, &dir, &who)
    })
    .await;
    let version = match done {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("saving: {e}")),
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    app.editing.end(&space, &folder, &person);
    if old != d.text {
        tell_agent(&app, &person, &space, &folder, &saved_message(&old, &d.text, version)).await;
    } else {
        tell_agent(&app, &person, &space, &folder, "I stopped editing this page in the browser, without changes.")
            .await;
    }
    axum::Json(json!({"base": history::hash(d.text.as_bytes()), "version": version})).into_response()
}

/// `POST /_/edit/<space>/<folder>/cancel`: they left without saving; the page's agent is told.
pub async fn cancel(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
) -> Response {
    let (person, _, _) = match reader(&app, &headers, &space, &folder).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    if app.editing.end(&space, &folder, &person) {
        tell_agent(
            &app,
            &person,
            &space,
            &folder,
            "I stopped editing this page in the browser, without saving: nothing changed.",
        )
        .await;
    }
    axum::Json(json!({})).into_response()
}

#[derive(serde::Deserialize)]
pub struct UploadQuery {
    #[serde(default)]
    name: String,
}

/// A picture's type from its first bytes: its file extension. Only these; never SVG (it can hold scripts) or HTML.
pub fn picture_ext(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if data.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpg")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some("gif")
    } else if data.len() > 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// A picture's file name from what the browser called it: lower case letters, digits and hyphens.
pub fn picture_stem(name: &str) -> String {
    let file = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    let mut out = String::new();
    for c in stem.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out: String = out.trim_matches('-').chars().take(60).collect();
    if out.is_empty() { "picture".into() } else { out }
}

/// `POST /_/edit/<space>/<folder>/upload?name=…` (the picture's bytes): saved as `img/<name>.<type>` in the page's
/// folder, never over a file that's there (`-2`, `-3`… instead). Answers its path, for the link.
pub async fn upload(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
    axum::extract::Query(q): axum::extract::Query<UploadQuery>,
    body: axum::body::Bytes,
) -> Response {
    let (_, cfg, _) = match gate(&app, &headers, &space, &folder).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    if body.len() > MAX_PICTURE {
        return json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            &format!("a picture may be at most {} MB", MAX_PICTURE >> 20),
        );
    }
    let Some(ext) = picture_ext(&body) else {
        return json_error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "only PNG, JPEG, GIF and WebP pictures");
    };
    let (root, stem) = (cfg.dir.clone(), picture_stem(&q.name));
    let done = tokio::task::spawn_blocking(move || -> std::io::Result<String> {
        for i in 1..100 {
            let name = if i == 1 { format!("img/{stem}.{ext}") } else { format!("img/{stem}-{i}.{ext}") };
            match write_beneath(&root, &format!("{folder}/{name}"), &body, false) {
                Ok(()) => return Ok(name),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::other("too many pictures by that name"))
    })
    .await;
    match done {
        Ok(Ok(path)) => axum::Json(json!({"path": path})).into_response(),
        Ok(Err(e)) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("saving the picture: {e}")),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_written_and_removed_beneath_the_space_only() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("p")).unwrap();
        write_beneath(d.path(), "p/index.md", b"one", true).unwrap();
        write_beneath(d.path(), "p/index.md", b"two", true).unwrap();
        assert_eq!(std::fs::read(d.path().join("p/index.md")).unwrap(), b"two");
        write_beneath(d.path(), "p/img/a.png", b"png", false).unwrap();
        assert!(write_beneath(d.path(), "p/img/a.png", b"other", false).is_err(), "never over a file that's there");
        assert_eq!(std::fs::read(d.path().join("p/img/a.png")).unwrap(), b"png");
        assert!(write_beneath(d.path(), "p/.hidden", b"x", true).is_err());
        assert!(write_beneath(d.path(), "../x", b"x", true).is_err());
        // Through a link: refused, and the target untouched.
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), d.path().join("p/out")).unwrap();
        assert!(write_beneath(d.path(), "p/out/x.md", b"x", true).is_err());
        assert!(std::fs::read_dir(outside.path()).unwrap().next().is_none());
        // No temporary files left behind.
        let left: Vec<_> = std::fs::read_dir(d.path().join("p")).unwrap().flatten().map(|e| e.file_name()).collect();
        assert!(left.iter().all(|n| !n.to_string_lossy().ends_with(".tmp")), "{left:?}");
        remove_beneath(d.path(), "p/img/a.png").unwrap();
        assert!(!d.path().join("p/img/a.png").exists());
    }

    #[test]
    fn a_version_is_restored_as_a_new_one() {
        let vault = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let h = History::new(state.path()).unwrap();
        let dir = vault.path().join("p");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.md"), "# One\n").unwrap();
        assert_eq!(h.record("s", "p", &dir, "disk").unwrap(), Some(1));
        // A different size: history looks at sizes and change times, and two writes within the file system's clock
        // tick (a few milliseconds on the build server) share a change time.
        std::fs::write(dir.join("index.md"), "# Second\n").unwrap();
        std::fs::write(dir.join("new.png"), b"png").unwrap();
        assert_eq!(h.record("s", "p", &dir, "person:nathan").unwrap(), Some(2));
        let versions = h.versions("s", "p");
        restore_files(&h, vault.path(), "p", &versions[0], &versions[1].files).unwrap();
        assert_eq!(h.record("s", "p", &dir, "person:nathan restore:1").unwrap(), Some(3));
        assert_eq!(std::fs::read_to_string(dir.join("index.md")).unwrap(), "# One\n");
        assert!(!dir.join("new.png").exists());
        let v = h.versions("s", "p");
        assert_eq!(by(&v[2]), "nathan, restoring version 1");
        assert_eq!(changes(Some(&v[1]), &v[2]), "text changed, 1 file removed");
        assert_eq!(
            by(&Version { n: 4, who: "disk".into(), agent: Some("qa@agents".into()), ..v[0].clone() }),
            "changed on disk, likely by qa@agents"
        );
        let html = diff_html("a\nb\n", "a\nc\n");
        assert!(
            html.contains(r#"<span class="diff-del"><span class="diff-mark" aria-hidden="true">−</span>b</span>"#),
            "{html}"
        );
        assert!(diff_html("<x>\n", "<y>\n").contains("&lt;y&gt;"));
    }
    #[test]
    fn a_draft_merges_with_the_agents_change_and_conflicts_are_marked() {
        let base = "# Page\n\nOne.\n\nTwo.\n\nThree.\n";
        let mine = "# Page\n\nOne, edited.\n\nTwo.\n\nThree.\n";
        let theirs = "# Page\n\nOne.\n\nTwo.\n\nThree, by the agent.\n";
        assert_eq!(merge3(base, mine, theirs), ("# Page\n\nOne, edited.\n\nTwo.\n\nThree, by the agent.\n".into(), 0));
        let (t, n) = merge3(base, "# Page\n\nMine.\n\nTwo.\n\nThree.\n", "# Page\n\nTheirs.\n\nTwo.\n\nThree.\n");
        assert_eq!(n, 1);
        assert!(t.contains("<<<<<<< yours") && t.contains(">>>>>>> the page's"), "{t}");
    }

    #[test]
    fn a_save_tells_the_agent_its_diff_on_one_line() {
        let m = saved_message("a\nb\n", "a\nc\n", Some(4));
        assert!(m.starts_with("I saved my edits to this page (version 4 in its history)."), "{m}");
        assert!(!m.contains('\n') && m.contains(r#"-b\n+c\n"#), "{m}");
        let long: String = (0..2000).map(|i| format!("line {i}\n")).collect();
        let m = saved_message("", &long, None);
        assert!(m.contains("2000 lines of index.md changed") && !m.contains('\n'), "{m}");
    }

    #[test]
    fn only_pictures_are_taken_and_named_safely() {
        assert_eq!(picture_ext(b"\x89PNG\r\n\x1a\nrest"), Some("png"));
        assert_eq!(picture_ext(&[0xff, 0xd8, 0xff, 0xe0]), Some("jpg"));
        assert_eq!(picture_ext(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(picture_ext(b"<svg onload=alert(1)>"), None);
        assert_eq!(picture_ext(b"<html><script>"), None);
        assert_eq!(picture_stem("Screen Shot 2026-12-02 at 10.04.png"), "screen-shot-2026-12-02-at-10-04");
        assert_eq!(picture_stem("../../etc/passwd"), "passwd");
        assert_eq!(picture_stem(".png"), "picture");
    }
}
