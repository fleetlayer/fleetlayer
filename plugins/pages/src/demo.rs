//! `fleetlayer-pages demo`: the pages site with a made-up space, one made-up person signed in and every access
//! question answered yes, for screenshots (VisualCI, `scripts/screenshots/pages.mjs`) and for trying the editor. Its
//! pages, history and clock are fixed, so two runs look the same. It listens on loopback unless told otherwise, and
//! nothing in it is real.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use crate::space::{self, Cache, SpaceConfig};
use crate::{apps, auth, history, web};

/// The session the demo signs its person in with: a browser sends `pages_session=<this>`.
pub const SESSION: &str = "demo-session";

const QA_V1: &str = "---
session: qa@build-server
---
# Signing flow: QA on the new editor

What passed and what didn't on the staging build, desktop and phone.

## Desktop

- [x] Fields keep their place when the PDF zooms
- [ ] The signature box clips at 125%

![The editor at full width](img/desktop.svg)
";

const QA_V2: &str = "---
session: qa@build-server
---
# Signing flow: QA on the new editor

What passed and what didn't on the staging build, desktop and phone.

## Desktop

- [x] Fields keep their place when the PDF zooms
- [x] The signature box fits at 125%

![The editor at full width](img/desktop.svg)

## Phone

![The editor on a phone](img/phone.svg)
";

const QA_V3: &str = "---
session: qa@build-server
---
# Signing flow: QA on the new editor

What passed and what didn't on the staging build, desktop and phone. Ready for review.

## Desktop

- [x] Fields keep their place when the PDF zooms
- [x] The signature box fits at 125%

![The editor at full width](img/desktop.svg)

## Phone

> [!NOTE]
> Checked on a 390-pixel screen in light and dark.

![The editor on a phone](img/phone.svg)
";

const NOTES: &str = "# Release notes, December

What's in this month's release, in plain words.

| Change | Who it's for |
| --- | --- |
| Faster sign-in | Everyone |
| Exports in bulk | Admins |
";

const VOICES: &str = "---
chat: off
---
# Narration voices

Two voices for the explainer's narration: play each and pick one.

![Calm, a little slower](voices/calm.wav)
![Bright, a little faster](voices/bright.wav)

The opening has no sound yet: pick a voice and it goes on next.

![Opening shot, first cut](voices/opening.webm)
";

/// The opening shot's clip: three seconds of an indigo square crossing a grey mock screen, 640×360 VP9, made with
/// ffmpeg (two `color` sources, `drawbox` for the screen, `overlay=x='56+t*140'` for the square).
const OPENING: &[u8] = include_bytes!("demo-opening.webm");

/// A silent WAV of `tenths` tenths of a second (8 kHz, 8-bit, mono): a player shows its real length, and the bytes
/// are the same every time.
fn silence(tenths: u32) -> Vec<u8> {
    let samples = 800 * tenths;
    let mut w = Vec::with_capacity(44 + samples as usize);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + samples).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&1u16.to_le_bytes()); // mono
    w.extend_from_slice(&8000u32.to_le_bytes());
    w.extend_from_slice(&8000u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&8u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&samples.to_le_bytes());
    w.resize(44 + samples as usize, 128);
    w
}

fn picture(w: u32, h: u32, label: &str) -> String {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}"><rect width="{w}" height="{h}" fill="#e8ecf4"/><rect x="16" y="16" width="{a}" height="24" rx="4" fill="#c5cde0"/><rect x="16" y="56" width="{b}" height="{c}" rx="6" fill="#d6dcea"/><text x="{x}" y="{y}" font-family="Inter Variable, Inter, sans-serif" font-size="16" fill="#5a6378" text-anchor="middle">{label}</text></svg>"##,
        a = w / 3,
        b = w - 32,
        c = h - 72,
        x = w / 2,
        y = h / 2 + 20,
    )
}

/// Writes the demo's space under `root` and its history under `state`, as of fixed dates.
pub fn make(root: &Path, state: &Path) -> anyhow::Result<history::History> {
    let space = root.join("demo");
    std::fs::create_dir_all(&space)?;
    std::fs::write(space.join(space::MARKER), "")?;
    let qa = space.join("2026-11-28-signing-qa");
    std::fs::create_dir_all(qa.join("img"))?;
    std::fs::write(qa.join("img/desktop.svg"), picture(960, 540, "Desktop"))?;
    let h = history::History::new(state)?;
    let rec = |dir: &Path, folder: &str, who: &str, at: &str| h.record_at("demo", folder, dir, who, at);
    std::fs::write(qa.join("index.md"), QA_V1)?;
    rec(&qa, "2026-11-28-signing-qa", "disk", "2026-11-28T09:12:00Z")?;
    std::fs::write(qa.join("img/phone.svg"), picture(390, 844, "Phone"))?;
    std::fs::write(qa.join("index.md"), QA_V2)?;
    rec(&qa, "2026-11-28-signing-qa", "disk", "2026-11-28T15:40:00Z")?;
    std::fs::write(qa.join("index.md"), QA_V3)?;
    rec(&qa, "2026-11-28-signing-qa", "person:sam", "2026-11-29T10:05:00Z")?;
    let notes = space.join("2026-11-27-release-notes");
    std::fs::create_dir_all(&notes)?;
    std::fs::write(notes.join("index.md"), NOTES)?;
    rec(&notes, "2026-11-27-release-notes", "disk", "2026-11-27T08:00:00Z")?;
    let voices = space.join("2026-11-26-narration-voices");
    std::fs::create_dir_all(voices.join("voices"))?;
    std::fs::write(voices.join("voices/calm.wav"), silence(84))?;
    std::fs::write(voices.join("voices/bright.wav"), silence(61))?;
    std::fs::write(voices.join("voices/opening.webm"), OPENING)?;
    std::fs::write(voices.join("index.md"), VOICES)?;
    rec(&voices, "2026-11-26-narration-voices", "disk", "2026-11-26T16:30:00Z")?;
    Ok(h)
}

/// The QA page's chat so far: Sam's question with a picture, and the agent's answer. Fixed, like the pages.
const CHAT: &str = r#"{"messages": [
  {"id": "demo-m1", "at": "2026-11-29T10:12:00Z", "from": "person:sam", "state": "sent", "to": "qa@build-server",
   "text": "The signature box still clips on my phone. Here's what I see.",
   "attachments": [{"name": "picture-1.jpg", "kind": "picture", "bytes": 184320},
                   {"name": "console-log.txt", "kind": "file", "bytes": 6144}]},
  {"id": "demo-m2", "at": "2026-11-29T10:14:00Z", "from": "qa@build-server",
   "text": "Found it: the box kept a fixed 340px width. It now fits the column at 320 and 390 pixels, and the page shows both."}
]}"#;

/// The demo's chat: a made-up control plane on loopback whose one session, `qa@build-server`, is idle and takes
/// pictures and files, and takes every message it's sent.
async fn chat(dir: &Path) -> anyhow::Result<Arc<crate::chat::Chat>> {
    use axum::routing::{get, post};
    let fleet = serde_json::json!({"sessions": [{"sessionId": "demo-qa", "node": "build-server", "meta": {
        "tab": "qa", "status": "idle", "statusChangedAt": "2026-11-29T10:14:00Z",
        "capabilities": {"say": {"multiline": true, "pictures": {}, "files": {}}}}}]});
    let r = axum::Router::new()
        .route("/v1/fleet", get(move || std::future::ready(axum::Json(fleet.clone()))))
        .route("/v1/sessions/{action}", post(|| async { axum::Json(serde_json::json!({})) }))
        .layer(axum::extract::DefaultBodyLimit::max(16 << 20));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://127.0.0.1:{}", l.local_addr()?.port());
    tokio::spawn(async move { axum::serve(l, r).await });
    let token = dir.join("control-token");
    std::fs::write(&token, "made-up")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600))?;
    }
    let chats = dir.join("state/chats/demo");
    std::fs::create_dir_all(&chats)?;
    std::fs::write(chats.join("2026-11-28-signing-qa.json"), CHAT)?;
    let control = crate::chat::Control::new(&crate::chat::ControlConfig { url, token_file: token }, dir)?;
    let chat = Arc::new(crate::chat::Chat::new(control, &dir.join("state"))?);
    chat.read_fleet().await;
    Ok(chat)
}

/// `fleetlayer-pages demo [--listen <address>]`.
pub async fn run(args: &[String]) -> anyhow::Result<()> {
    let mut listen: SocketAddr = "127.0.0.1:7695".parse()?;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--listen" => listen = it.next().ok_or_else(|| anyhow::anyhow!("--listen needs an address"))?.parse()?,
            other => anyhow::bail!("unknown argument {other:?} (demo takes --listen <address>)"),
        }
    }
    let dir = std::env::temp_dir().join(format!("fleetlayer-pages-demo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let h = make(&dir.join("vault"), &dir.join("state"))?;
    let mut spaces = BTreeMap::new();
    spaces.insert(
        "demo".to_string(),
        SpaceConfig {
            dir: dir.join("vault/demo"),
            title: Some("Demo".into()),
            owner: Some("person:sam".into()),
            tenant: None,
            apps: None,
            untrusted: false,
            sessions: vec![],
        },
    );
    let person = auth::Person {
        sub: "demo-person".into(),
        tenant: "demo".into(),
        handle: Some("sam".into()),
        name: Some("Sam".into()),
        sid: None,
    };
    let app = web::App {
        history: Some(Arc::new(h)),
        state: dir.join("state"),
        editing: Default::default(),
        spaces,
        auth: auth::Auth::demo(SESSION, person).await,
        trusted_proxies: vec![],
        login_hint: None,
        cache: Cache::default(),
        base_url: None,
        apps_domain: None,
        broker: apps::Broker::default(),
        chat: Some(chat(&dir).await?),
        shares: None,
        private_behind_cloudflare: false,
    };
    let listener = tokio::net::TcpListener::bind(listen).await?;
    eprintln!(
        "fleetlayer-pages demo on http://{}/demo/ (made-up pages in {}): send the cookie {}={SESSION}",
        listener.local_addr()?,
        dir.display(),
        auth::COOKIE
    );
    let app = Arc::new(app);
    if let Some(chat) = app.chat.clone() {
        tokio::spawn(chat.run(app.clone()));
    }
    web::serve(app, listener).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_demo_is_the_same_every_time() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let ha = make(&a.path().join("v"), &a.path().join("s")).unwrap();
        let hb = make(&b.path().join("v"), &b.path().join("s")).unwrap();
        let va = ha.versions("demo", "2026-11-28-signing-qa");
        assert_eq!(va, hb.versions("demo", "2026-11-28-signing-qa"));
        assert_eq!(va.len(), 3);
        assert_eq!(va[2].who, "person:sam");
        // The voices page's samples are real WAV files a player can read: 8.4 s of silence.
        let wav = std::fs::read(a.path().join("v/demo/2026-11-26-narration-voices/voices/calm.wav")).unwrap();
        assert_eq!((&wav[..4], &wav[8..12], wav.len()), (&b"RIFF"[..], &b"WAVE"[..], 44 + 8000 * 84 / 10));
        // The opening shot is a WebM clip (an EBML header) a video player can show.
        let clip = std::fs::read(a.path().join("v/demo/2026-11-26-narration-voices/voices/opening.webm")).unwrap();
        assert_eq!(&clip[..4], &[0x1a, 0x45, 0xdf, 0xa3]);
    }
}
