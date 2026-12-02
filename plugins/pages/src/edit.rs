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
#[allow(clippy::result_large_err)]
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
    let crumbs = crumbs(cfg, &name, &folder, &title, Some("History"));
    web::html_page(StatusCode::OK, web::layout(&format!("History of {title} · Pages"), &crumbs, &body, None, true))
}

fn crumbs(cfg: &SpaceConfig, name: &str, folder: &str, title: &str, last: Option<&str>) -> Vec<Crumb> {
    let mut c = vec![
        Crumb {
            label: cfg.title.clone().unwrap_or_else(|| name.to_string()),
            href: Some(format!("/{}/", url_seg(name))),
        },
        Crumb { label: title.to_string(), href: Some(format!("/{}/{}/", url_seg(name), url_seg(folder))) },
    ];
    if let Some(l) = last {
        c.push(Crumb {
            label: l.to_string(),
            href: Some(format!("/_/history/{}/{}/", url_seg(name), url_seg(folder))),
        });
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
    let crumbs = crumbs(cfg, &name, &folder, &title, Some("History"));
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
        std::fs::write(dir.join("index.md"), "# Two\n").unwrap();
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
}
