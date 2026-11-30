//! Pictures a person sends with a say (`SessionAction::Say { images }`), made fit for the agent to open and kept in a
//! per-session inbox for [`KEEP_DAYS`] days: `~/.local/state/fleetlayer/inbox/<session id>/`.
//!
//! The bytes are never written as they came. Each picture is decoded as the type its first bytes say (PNG or JPEG
//! only), refused past [`MAX_SIDE`] pixels a side or [`MAX_PIXELS`] in all, and encoded again from its pixels alone: no
//! metadata, nothing after its end, nothing another program could read as another kind of file. The file's extension
//! comes from that type alone. A message's pictures are written once, under a name made from its ID, so a retry of the
//! same message pastes the same files.
//!
//! Folders are mode 0700 and files 0600; files older than [`KEEP_DAYS`] days are removed when the node starts and every
//! six hours after, and a removal that fails shows on the node's health.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use base64::Engine;
use fleetlayer_protocol::link::SayImage;
use sha2::{Digest, Sha256};

/// How long a picture is kept.
pub const KEEP_DAYS: u64 = 30;
/// The most pixels a side, and in all: what's past either is refused, never scaled here.
pub const MAX_SIDE: u32 = 12_000;
pub const MAX_PIXELS: u64 = 40_000_000;
/// The most memory one decode may take.
const MAX_ALLOC: u64 = 512 << 20;

/// The inbox under `home`.
pub fn root(home: &Path) -> PathBuf {
    home.join(".local/state/fleetlayer/inbox")
}

/// The kinds of picture taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Png,
    Jpeg,
}

impl Kind {
    /// By the first bytes alone.
    fn sniff(b: &[u8]) -> Option<Kind> {
        if b.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Kind::Png)
        } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Kind::Jpeg)
        } else {
            None
        }
    }

    fn ext(self) -> &'static str {
        match self {
            Kind::Png => "png",
            Kind::Jpeg => "jpg",
        }
    }

    fn format(self) -> image::ImageFormat {
        match self {
            Kind::Png => image::ImageFormat::Png,
            Kind::Jpeg => image::ImageFormat::Jpeg,
        }
    }
}

/// A picture made fit to keep: its pixels encoded again, and the extension its kind gives.
fn reencode(raw: &[u8]) -> Result<(Vec<u8>, &'static str), String> {
    let kind = Kind::sniff(raw).ok_or("a picture is a PNG or a JPEG")?;
    let mut reader = image::ImageReader::with_format(Cursor::new(raw), kind.format());
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let (w, h) = reader.into_dimensions().map_err(|e| format!("the picture can't be read: {e}"))?;
    if u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(format!("the picture is {w}×{h}: at most {MAX_PIXELS} pixels"));
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(raw), kind.format());
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let img = reader.decode().map_err(|e| format!("the picture can't be read: {e}"))?;
    let mut out = Vec::new();
    match kind {
        Kind::Png => img
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .map_err(|e| format!("the picture can't be written: {e}"))?,
        Kind::Jpeg => {
            let rgb = image::DynamicImage::ImageRgb8(img.to_rgb8());
            let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
            rgb.write_with_encoder(enc).map_err(|e| format!("the picture can't be written: {e}"))?;
        }
    }
    Ok((out, kind.ext()))
}

/// Write message `id`'s pictures for session `session_id` into the inbox under `home`, once: a picture already written
/// for the same message is used again. Answers their paths, in order. Without an ID, each say writes new files.
pub fn write(home: &Path, session_id: &str, id: Option<&str>, images: &[SayImage]) -> Result<Vec<PathBuf>, String> {
    if images.is_empty() {
        return Ok(vec![]);
    }
    if session_id.is_empty() || session_id.contains(['/', '\\']) || session_id.starts_with('.') {
        return Err("this session's ID can't name a folder".into());
    }
    let dir = root(home).join(session_id);
    make_private_dir(&dir).map_err(|e| format!("making the session's inbox: {e}"))?;
    // A name from the message's ID (one person's IDs never meet another's: the node gets <person>/<id>).
    let key = match id {
        Some(id) => hex::encode(&Sha256::digest(id.as_bytes())[..8]),
        None => format!("{}-{}", jiff::Timestamp::now().as_second(), hex::encode(rand_bytes())),
    };
    let mut paths = vec![];
    for (n, image) in images.iter().enumerate() {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(image.data.as_bytes())
            .map_err(|_| format!("picture {} isn't base64", n + 1))?;
        let kind = Kind::sniff(&raw).ok_or_else(|| format!("picture {} is neither a PNG nor a JPEG", n + 1))?;
        let path = dir.join(format!("{key}-{}.{}", n + 1, kind.ext()));
        if !path.is_file() {
            let (bytes, _) = reencode(&raw).map_err(|e| format!("picture {}: {e}", n + 1))?;
            write_private(&path, &bytes).map_err(|e| format!("keeping picture {}: {e}", n + 1))?;
        }
        paths.push(path);
    }
    Ok(paths)
}

fn rand_bytes() -> [u8; 4] {
    let mut b = [0u8; 4];
    getrandom(&mut b);
    b
}

fn getrandom(b: &mut [u8]) {
    use std::io::Read;
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(b);
    }
}

fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for d in [dir, dir.parent().unwrap_or(dir)] {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

/// Written whole to a new file of mode 0600, then renamed into place.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("part");
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// Why the last clean-up failed, while it does: shown on the node's health.
static PROBLEM: Mutex<Option<String>> = Mutex::new(None);

/// Remove pictures older than [`KEEP_DAYS`] days, and folders left empty.
pub fn clean(home: &Path) -> Result<usize, String> {
    let root = root(home);
    let Ok(sessions) = std::fs::read_dir(&root) else { return Ok(0) };
    let cutoff = SystemTime::now() - Duration::from_secs(KEEP_DAYS * 86_400);
    let mut removed = 0;
    for s in sessions.flatten() {
        let dir = s.path();
        let Ok(files) = std::fs::read_dir(&dir) else { continue };
        let mut left = 0;
        for f in files.flatten() {
            let old = f.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < cutoff);
            if old {
                std::fs::remove_file(f.path()).map_err(|e| format!("removing {}: {e}", f.path().display()))?;
                removed += 1;
            } else {
                left += 1;
            }
        }
        if left == 0 {
            let _ = std::fs::remove_dir(&dir);
        }
    }
    Ok(removed)
}

/// Clean the inbox now and every six hours, for as long as the node runs.
pub async fn keep_clean(home: PathBuf) {
    loop {
        let h = home.clone();
        let r = tokio::task::spawn_blocking(move || clean(&h)).await.unwrap_or_else(|e| Err(e.to_string()));
        match r {
            Ok(n) => {
                if n > 0 {
                    tracing::info!(removed = n, "removed pictures older than {KEEP_DAYS} days from the inbox");
                }
                *PROBLEM.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
            Err(e) => {
                tracing::warn!("cleaning the pictures inbox: {e}");
                *PROBLEM.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
            }
        }
        tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
    }
}

/// The node's health: a clean-up of the inbox that failed.
pub fn problems() -> Vec<String> {
    PROBLEM
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|e| vec![format!("the pictures inbox can't be cleaned ({e})")])
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([255, 0, 0]));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(img).write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        out
    }

    fn say(bytes: &[u8]) -> SayImage {
        SayImage { media_type: "image/png".into(), data: base64::engine::general_purpose::STANDARD.encode(bytes) }
    }

    #[test]
    fn a_picture_is_encoded_again_from_its_pixels_alone() {
        // A PNG with something after its end (another file hidden in it).
        let mut sly = png(8, 8);
        sly.extend_from_slice(b"PK\x03\x04 a zip file after IEND");
        let (clean, ext) = reencode(&sly).unwrap();
        assert_eq!(ext, "png");
        assert!(!clean.windows(4).any(|w| w == b"PK\x03\x04"), "nothing after the image survives");
        assert!(clean.ends_with(&[0xAE, 0x42, 0x60, 0x82]), "ends at IEND");
        // A JPEG comes out as a JPEG; anything else is refused.
        let mut jpg = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::new(4, 4))
            .write_to(&mut Cursor::new(&mut jpg), image::ImageFormat::Jpeg)
            .unwrap();
        assert_eq!(reencode(&jpg).unwrap().1, "jpg");
        assert!(reencode(b"GIF89a....").is_err());
        assert!(reencode(b"\x89PNG\r\n\x1a\nnot really").is_err());
    }

    #[test]
    fn a_picture_too_big_is_refused_before_it_is_decoded() {
        let big = png(MAX_SIDE + 1, 1);
        assert!(reencode(&big).is_err());
    }

    #[test]
    fn a_messages_pictures_are_written_once_privately_and_cleaned_after_thirty_days() {
        let d = tempfile::tempdir().unwrap();
        let images = [say(&png(4, 4)), say(&png(2, 2))];
        let paths = write(d.path(), "s1", Some("p/m-1"), &images).unwrap();
        assert_eq!(paths.len(), 2);
        assert!(paths[0].extension().unwrap() == "png");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&paths[0]).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(paths[0].parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        }
        // The same message again: the same files, not rewritten.
        let before = std::fs::metadata(&paths[0]).unwrap().modified().unwrap();
        assert_eq!(write(d.path(), "s1", Some("p/m-1"), &images).unwrap(), paths);
        assert_eq!(std::fs::metadata(&paths[0]).unwrap().modified().unwrap(), before);
        // Not a folder outside the inbox.
        assert!(write(d.path(), "../x", Some("m"), &images).is_err());
        // Old files go, and an emptied folder with them.
        let old = SystemTime::now() - Duration::from_secs((KEEP_DAYS + 1) * 86_400);
        for p in &paths {
            std::fs::File::options().write(true).open(p).unwrap().set_modified(old).unwrap();
        }
        assert_eq!(clean(d.path()).unwrap(), 2);
        assert!(!paths[0].parent().unwrap().exists());
    }
}
