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

/// A cut to review (sc-12396): the opening clip, with the page's chat, where one review has gone and been answered.
const CUT: &str = "---
session: qa@build-server
---
# Opening shot, second cut

The square now crosses at half speed. Review it and say what to change.

![Opening shot, second cut](opening.webm)

The narration that goes over it, in the calm voice:

![Narration, take 1](narration.wav)
";

/// The cut's chat: Sam's first review of the first cut (`FIRST_CUT` becomes its hash), with a marked frame, and the
/// agent's answer, which marks two of its three comments done.
const CUT_CHAT: &str = r#"{"messages": [
  {"id": "demo-r1", "at": "2026-11-25T14:02:00Z", "from": "person:sam", "state": "sent", "to": "qa@build-server",
   "text": "First pass.",
   "review": {"file": "opening.webm", "round": 1, "cut": "FIRST_CUT", "comments": [
     {"at": 400, "text": "It starts moving before the screen has settled."},
     {"at": 500, "end": 1400, "text": "Too fast through the middle: half speed here.", "done": true},
     {"at": 2600, "mark": {"shape": "box", "x": 610, "y": 300, "w": 220, "h": 380}, "picture": 1,
      "text": "The square lands off the grid: line it up with this column.", "done": true}]},
   "attachments": [{"name": "picture-1.jpg", "kind": "picture", "bytes": 41210}]},
  {"id": "demo-r2", "at": "2026-11-25T14:09:00Z", "from": "qa@build-server",
   "text": "Second cut is up: the square crosses at half speed and stops on the column. It still starts at once: the screen's fade comes in the next cut.",
   "done": {"file": "opening.webm", "round": 1, "comments": [2, 3]}}
]}"#;

/// The opening shot's clip: three seconds of an indigo square crossing a grey mock screen, 640×360 VP9, made with
/// ffmpeg (two `color` sources, `drawbox` for the screen, `overlay=x='56+t*140'` for the square).
const OPENING: &[u8] = include_bytes!("demo-opening.webm");

/// The opening shot's first cut, which the chat's first review was about: the same clip at twice the speed, held on
/// its last frame (ffmpeg `setpts=0.5*PTS,fps=30,tpad=stop_mode=clone:stop=45`).
const OPENING_FIRST: &[u8] = include_bytes!("demo-opening-first.webm");

/// A WAV of `tenths` tenths of a second (8 kHz, 8-bit, mono) that looks like speech without being any: bursts of a
/// low hum a syllable long, in words, with pauses between them, so a review's waveform has something to show. A player
/// shows its real length, and the bytes are the same every time for the same `seed`.
fn voice(tenths: u32, seed: u32) -> Vec<u8> {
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
    let start = w.len();
    w.resize(start + samples as usize, 128);
    let pcm = &mut w[start..];
    let mut rng = seed.wrapping_mul(2_654_435_761).max(1);
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        rng
    };
    let tau = std::f64::consts::TAU;
    let mut i = 2_400;
    while i + 2_400 < pcm.len() {
        for _ in 0..2 + next() % 3 {
            let len = (1_200 + next() % 1_400) as usize;
            let loud = f64::from(40 + next() % 70);
            for k in 0..len.min(pcm.len().saturating_sub(i)) {
                let env = (std::f64::consts::PI * k as f64 / len as f64).sin().powi(2);
                let t = (i + k) as f64 / 8_000.0;
                let hum = 0.7 * (tau * 150.0 * t).sin() + 0.3 * (tau * 300.0 * t).sin();
                pcm[i + k] = (128.0 + loud * env * hum).round().clamp(0.0, 255.0) as u8;
            }
            i += len + 160;
        }
        i += (1_600 + next() % 3_200) as usize;
    }
    w
}

/// The QA page's pictures: a drawn signing editor (a PDF page with its fields and a signed signature box), wide or
/// phone-shaped, so the demo's screens show what the page is about instead of a grey box.
fn picture(w: u32, h: u32) -> String {
    let phone = w < 600;
    let mut svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}"><rect width="{w}" height="{h}" fill="#f3f5f9"/><rect width="{w}" height="48" fill="#fff"/><rect y="47" width="{w}" height="1" fill="#e3e7ef"/><rect x="16" y="14" width="20" height="20" rx="5" fill="#2563eb"/><rect x="46" y="20" width="120" height="8" rx="4" fill="#c9d0dd"/><rect x="{zx}" y="13" width="54" height="22" rx="11" fill="#eef2f8"/><text x="{tx}" y="28" font-family="Inter, sans-serif" font-size="12" fill="#4b5568" text-anchor="middle">125%</text>"##,
        zx = w - 70,
        tx = w - 43,
    );
    let line = |x: u32, y: u32, len: u32, fill: &str| {
        format!(r##"<rect x="{x}" y="{y}" width="{len}" height="7" rx="3.5" fill="{fill}"/>"##)
    };
    let field = |x: u32, y: u32, fw: u32, text: u32| {
        format!(
            r##"<rect x="{x}" y="{y}" width="{fw}" height="32" rx="4" fill="#eef4ff" stroke="#3b82f6" stroke-width="1.5"/><rect x="{tx}" y="{ty}" width="{text}" height="8" rx="4" fill="#9fb5dc"/>"##,
            tx = x + 12,
            ty = y + 12,
        )
    };
    // The page: left edge, width, top.
    let (px, pw, py) = if phone { (16, w - 32, 64) } else { (236, 464, 72) };
    let ph = h - py - if phone { 16 } else { 24 };
    svg += &format!(r##"<rect x="{px}" y="{py}" width="{pw}" height="{ph}" rx="3" fill="#fff" stroke="#dde2ea"/>"##);
    let (ix, iw) = (px + 28, pw - 56);
    for (i, frac) in [100u32, 92, 96, 58].iter().enumerate() {
        svg += &line(ix, py + 32 + i as u32 * 18, iw * frac / 100, "#dfe3ea");
    }
    let fy = py + 120;
    svg += &line(ix, fy, 48, "#c3cad6");
    if phone {
        svg += &field(ix, fy + 14, iw, 110);
        svg += &line(ix, fy + 66, 40, "#c3cad6");
        svg += &field(ix, fy + 80, iw, 70);
    } else {
        svg += &field(ix, fy + 14, iw * 62 / 100, 110);
        svg += &line(ix + iw * 66 / 100, fy, 40, "#c3cad6");
        svg += &field(ix + iw * 66 / 100, fy + 14, iw * 34 / 100, 64);
    }
    let ly = if phone { fy + 136 } else { fy + 70 };
    // A paragraph, and on a phone a second one after a gap (0).
    let body: &[u32] =
        if phone { &[94, 100, 88, 97, 72, 0, 96, 90, 99, 85, 64, 0, 92, 98, 70] } else { &[94, 100, 88, 97, 72] };
    for (i, frac) in body.iter().enumerate().filter(|(_, f)| **f > 0) {
        svg += &line(ix, ly + i as u32 * 18, iw * frac / 100, "#dfe3ea");
    }
    // The signature box, signed.
    let sh = if phone { 110 } else { 84 };
    let sy = py + ph - sh - 28;
    svg += &line(ix, sy - 16, 64, "#c3cad6");
    svg += &format!(
        r##"<rect x="{ix}" y="{sy}" width="{iw}" height="{sh}" rx="4" fill="#fff8e6" stroke="#f59e0b" stroke-width="1.5" stroke-dasharray="6 4"/><path d="M{a} {b} c14 -34 26 -34 22 -4 s-10 22 6 4 s18 -30 26 -10 s4 18 18 2 s16 -8 30 -2" fill="none" stroke="#1e3a8a" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"/>"##,
        a = ix + 28,
        b = sy + sh - 30,
    );
    if !phone {
        // The fields list on the left and the selected field's settings on the right.
        svg += r##"<rect y="48" width="200" height="492" fill="#fff"/><rect x="199" y="48" width="1" height="492" fill="#e3e7ef"/><rect x="12" y="60" width="176" height="30" rx="6" fill="#eaf1fe"/>"##;
        for i in 0..5u32 {
            let y = 68 + i * 38;
            svg += &format!(r##"<rect x="22" y="{y}" width="14" height="14" rx="3" fill="#dbe4f5"/>"##);
            svg += &line(46, y + 4, [96, 70, 110, 84, 60][i as usize], "#d5dbe6");
        }
        svg += &format!(
            r##"<rect x="{x}" y="48" width="220" height="492" fill="#fff"/><rect x="{x}" y="48" width="1" height="492" fill="#e3e7ef"/>"##,
            x = w - 220
        );
        for i in 0..4u32 {
            let y = 76 + i * 56;
            svg += &line(w - 200, y, 56, "#c3cad6");
            svg += &format!(
                r##"<rect x="{x}" y="{y2}" width="180" height="28" rx="5" fill="#f3f5f9" stroke="#e3e7ef"/>"##,
                x = w - 200,
                y2 = y + 14
            );
        }
    }
    svg + "</svg>"
}

/// Writes the demo's space under `root` and its history under `state`, as of fixed dates.
pub fn make(root: &Path, state: &Path) -> anyhow::Result<history::History> {
    let space = root.join("demo");
    std::fs::create_dir_all(&space)?;
    std::fs::write(space.join(space::MARKER), "")?;
    let qa = space.join("2026-11-28-signing-qa");
    std::fs::create_dir_all(qa.join("img"))?;
    std::fs::write(qa.join("img/desktop.svg"), picture(960, 540))?;
    let h = history::History::new(state)?;
    let rec = |dir: &Path, folder: &str, who: &str, at: &str| h.record_at("demo", folder, dir, who, at);
    std::fs::write(qa.join("index.md"), QA_V1)?;
    rec(&qa, "2026-11-28-signing-qa", "disk", "2026-11-28T09:12:00Z")?;
    std::fs::write(qa.join("img/phone.svg"), picture(390, 844))?;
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
    std::fs::write(voices.join("voices/calm.wav"), voice(84, 1))?;
    std::fs::write(voices.join("voices/bright.wav"), voice(61, 2))?;
    std::fs::write(voices.join("voices/opening.webm"), OPENING)?;
    std::fs::write(voices.join("index.md"), VOICES)?;
    let cut = space.join("2026-11-25-opening-cut");
    std::fs::create_dir_all(&cut)?;
    std::fs::write(cut.join("narration.wav"), voice(32, 3))?;
    std::fs::write(cut.join("opening.webm"), OPENING_FIRST)?;
    std::fs::write(
        cut.join("index.md"),
        CUT.replace("second cut", "first cut").replace("now crosses at half speed", "crosses"),
    )?;
    rec(&cut, "2026-11-25-opening-cut", "disk", "2026-11-25T13:50:00Z")?;
    std::fs::write(cut.join("opening.webm"), OPENING)?;
    std::fs::write(cut.join("index.md"), CUT)?;
    rec(&cut, "2026-11-25-opening-cut", "disk", "2026-11-25T14:10:00Z")?;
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
    std::fs::write(
        chats.join("2026-11-25-opening-cut.json"),
        CUT_CHAT.replace("FIRST_CUT", &history::hash(OPENING_FIRST)),
    )?;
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
        // The voices page's samples are real WAV files a player can read: 8.4 s of something like speech.
        let wav = std::fs::read(a.path().join("v/demo/2026-11-26-narration-voices/voices/calm.wav")).unwrap();
        assert_eq!((&wav[..4], &wav[8..12], wav.len()), (&b"RIFF"[..], &b"WAVE"[..], 44 + 8000 * 84 / 10));
        assert!(wav[44..].iter().any(|b| b.abs_diff(128) > 30), "loud enough to draw");
        // The cut page keeps its first cut in its history, as a review of it saw it.
        let cuts = ha.versions("demo", "2026-11-25-opening-cut");
        assert_eq!(cuts.len(), 2);
        assert_eq!(cuts[0].files["opening.webm"], history::hash(OPENING_FIRST));
        assert_ne!(cuts[0].files["opening.webm"], cuts[1].files["opening.webm"]);
        // The opening shot is a WebM clip (an EBML header) a video player can show.
        let clip = std::fs::read(a.path().join("v/demo/2026-11-26-narration-voices/voices/opening.webm")).unwrap();
        assert_eq!(&clip[..4], &[0x1a, 0x45, 0xdf, 0xa3]);
    }
}
