//! Pictures a person sends with a say (`SessionAction::Say { images }`), made fit for the agent to open and kept in a
//! per-session inbox for [`KEEP_DAYS`] days: `~/.local/state/fleetlayer/inbox/<session id>/`.
//!
//! The bytes are never written as they came. Each picture is decoded as the type its first bytes say (PNG or JPEG
//! only), refused past [`MAX_SIDE`] pixels a side or [`MAX_PIXELS`] in all (read from its header, before any decoding),
//! turned the way its orientation says, and encoded again from its pixels alone: no metadata, nothing after its end,
//! nothing another program could read as another kind of file. The file's extension comes from that type alone. One
//! picture is decoded at a time on a node. A message's pictures are written once, under a name made from its ID, so a
//! retry of the same message pastes the same files.
//!
//! Files of any kind (`SessionAction::Say { files }`, sc-9814) are kept as they came, never opened, run or made
//! executable, under the message's key, their place and a name made safe ([`l::file_name`]): `<key>-f<n>-<name>`.
//!
//! Folders are mode 0700 and files 0600, never through a symbolic link; files older than [`KEEP_DAYS`] days are removed
//! when the node starts and every six hours after (only real folders and regular files, never what a link points to),
//! and a removal that fails shows on the node's health.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use base64::Engine;
use fleetlayer_protocol::link::{self as l, SayFile, SayImage};
use sha2::{Digest, Sha256};

/// How long a picture is kept.
pub const KEEP_DAYS: u64 = 30;
/// The most pixels a side, and in all: what's past either is refused, never scaled here.
/// The phone sends 2,048 pixels a side at most, and Claude's API refuses more than 8,000.
pub const MAX_SIDE: u32 = 8_000;
pub const MAX_PIXELS: u64 = 16_000_000;
/// The most memory one decode may take.
const MAX_ALLOC: u64 = 256 << 20;
/// One decode at a time on a node, whatever the sessions.
static DECODING: Mutex<()> = Mutex::new(());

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

fn limited(raw: &[u8], kind: Kind) -> image::ImageReader<Cursor<&[u8]>> {
    let mut reader = image::ImageReader::with_format(Cursor::new(raw), kind.format());
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    reader
}

/// A picture made fit to keep: its pixels, turned upright, encoded again, and the extension its kind gives.
fn reencode(raw: &[u8]) -> Result<(Vec<u8>, &'static str), String> {
    use image::ImageDecoder;
    let kind = Kind::sniff(raw).ok_or("a picture is a PNG or a JPEG")?;
    // Its size from its header alone: a picture too big is refused before anything is decoded.
    let (w, h) = limited(raw, kind).into_dimensions().map_err(|e| format!("the picture can't be read: {e}"))?;
    if w > MAX_SIDE || h > MAX_SIDE || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(format!("the picture is {w}×{h}: at most {MAX_SIDE} a side and {MAX_PIXELS} pixels"));
    }
    let _one = DECODING.lock().unwrap_or_else(|e| e.into_inner());
    let mut decoder = limited(raw, kind).into_decoder().map_err(|e| format!("the picture can't be read: {e}"))?;
    let orientation = decoder.orientation().map_err(|e| format!("the picture can't be read: {e}"))?;
    let mut img = image::DynamicImage::from_decoder(decoder).map_err(|e| format!("the picture can't be read: {e}"))?;
    img.apply_orientation(orientation);
    let mut out = Vec::new();
    match kind {
        Kind::Png => img
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .map_err(|e| format!("the picture can't be written: {e}"))?,
        Kind::Jpeg => {
            let rgb = match img {
                image::DynamicImage::ImageRgb8(_) => img,
                other => image::DynamicImage::ImageRgb8(other.to_rgb8()),
            };
            let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
            rgb.write_with_encoder(enc).map_err(|e| format!("the picture can't be written: {e}"))?;
        }
    }
    Ok((out, kind.ext()))
}

/// Whether a session ID can name a folder and go into a pasted path as it is: letters, digits and `@ . _ : -`.
fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && id.len() <= 128
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'@' | b'.' | b'_' | b':' | b'-'))
}

/// Write message `id`'s pictures for session `session_id` into the inbox under `home`, once: a picture already written
/// for the same message is used again. Answers their paths, in order. Without an ID, each say writes new files.
pub fn write(home: &Path, session_id: &str, id: Option<&str>, images: &[SayImage]) -> Result<Vec<PathBuf>, String> {
    if images.is_empty() {
        return Ok(vec![]);
    }
    if !valid_session_id(session_id) {
        return Err("this session's ID can't name a folder".into());
    }
    let dir = root(home).join(session_id);
    make_private_dir(&dir).map_err(|e| format!("making the session's inbox: {e}"))?;
    let key = message_key(id);
    let mut paths = vec![];
    for (n, image) in images.iter().enumerate() {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(image.data.as_bytes())
            .map_err(|_| format!("picture {} isn't base64", n + 1))?;
        let kind = Kind::sniff(&raw).ok_or_else(|| format!("picture {} is neither a PNG nor a JPEG", n + 1))?;
        let path = dir.join(format!("{key}-{}.{}", n + 1, kind.ext()));
        // Already written for this message: a regular file, never what a link points to.
        let written = std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file());
        if !written {
            let (bytes, _) = reencode(&raw).map_err(|e| format!("picture {}: {e}", n + 1))?;
            write_private(&path, &bytes).map_err(|e| format!("keeping picture {}: {e}", n + 1))?;
        }
        paths.push(path);
    }
    Ok(paths)
}

/// Write message `id`'s files for session `session_id` into the inbox under `home`, as they came, once (as
/// [`write`]). Answers their paths, in order. Each is at most [`l::SAY_FILE_MAX`] bytes, and named safely or refused.
pub fn write_files(home: &Path, session_id: &str, id: Option<&str>, files: &[SayFile]) -> Result<Vec<PathBuf>, String> {
    if files.is_empty() {
        return Ok(vec![]);
    }
    if files.len() > l::SAY_FILES_MAX {
        return Err(format!("at most {} files with one message", l::SAY_FILES_MAX));
    }
    if !valid_session_id(session_id) {
        return Err("this session's ID can't name a folder".into());
    }
    let dir = root(home).join(session_id);
    make_private_dir(&dir).map_err(|e| format!("making the session's inbox: {e}"))?;
    let key = message_key(id);
    let mut paths = vec![];
    for (n, file) in files.iter().enumerate() {
        let name = l::file_name(&file.name).ok_or_else(|| format!("file {} has no name that can be kept", n + 1))?;
        if file.data.len() > l::SAY_FILE_MAX.div_ceil(3) * 4 + 4 {
            return Err(format!("file {} is over {} MB", n + 1, l::SAY_FILE_MAX >> 20));
        }
        let raw = base64::engine::general_purpose::STANDARD
            .decode(file.data.as_bytes())
            .map_err(|_| format!("file {} isn't base64", n + 1))?;
        if raw.len() > l::SAY_FILE_MAX {
            return Err(format!("file {} is over {} MB", n + 1, l::SAY_FILE_MAX >> 20));
        }
        let path = dir.join(format!("{key}-f{}-{name}", n + 1));
        let written = std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file());
        if !written {
            write_private(&path, &raw).map_err(|e| format!("keeping file {}: {e}", n + 1))?;
        }
        paths.push(path);
    }
    Ok(paths)
}

/// The start of every name a message's pictures and files are kept under: from its ID, so a retry finds them, or new.
fn message_key(id: Option<&str>) -> String {
    // A name from the message's ID (one person's IDs never meet another's: the node gets <person>/<id>).
    match id {
        Some(id) => hex::encode(&Sha256::digest(id.as_bytes())[..8]),
        None => format!("{}-{}", jiff::Timestamp::now().as_second(), hex::encode(rand_bytes())),
    }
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

/// The folder, made if it isn't there, refused when it or its parent is a symbolic link.
fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for d in [dir, dir.parent().unwrap_or(dir)] {
        if std::fs::symlink_metadata(d)?.file_type().is_symlink() {
            return Err(std::io::Error::other(format!("{} is a symbolic link", d.display())));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for d in [dir, dir.parent().unwrap_or(dir)] {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

/// Written whole to a new file of mode 0600 under a name nobody could have planted a link at (made new, never followed),
/// then renamed into place.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension(format!("{}.part", hex::encode(rand_bytes())));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600).custom_flags(nix::fcntl::OFlag::O_NOFOLLOW.bits());
    }
    let mut f = o.open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// Why the last clean-up failed, while it does: shown on the node's health.
static PROBLEM: Mutex<Option<String>> = Mutex::new(None);

/// Remove pictures older than [`KEEP_DAYS`] days, and folders left empty. Only real folders and regular files are
/// looked at, never what a link points to; one that can't be removed doesn't stop the rest, and the failures are
/// answered together.
pub fn clean(home: &Path) -> Result<usize, String> {
    let root = root(home);
    if std::fs::symlink_metadata(&root).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!("{} is a symbolic link, so nothing in it was removed", root.display()));
    }
    let Ok(sessions) = std::fs::read_dir(&root) else { return Ok(0) };
    let cutoff = SystemTime::now() - Duration::from_secs(KEEP_DAYS * 86_400);
    let (mut removed, mut failed) = (0, vec![]);
    for s in sessions.flatten() {
        let dir = s.path();
        if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_dir()) {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&dir) else { continue };
        let mut left = 0;
        for f in files.flatten() {
            let Ok(meta) = std::fs::symlink_metadata(f.path()) else { continue };
            if !meta.file_type().is_file() {
                left += 1;
                continue;
            }
            if meta.modified().is_ok_and(|t| t < cutoff) {
                match std::fs::remove_file(f.path()) {
                    Ok(()) => removed += 1,
                    Err(e) => {
                        failed.push(format!("{}: {e}", f.path().display()));
                        left += 1;
                    }
                }
            } else {
                left += 1;
            }
        }
        if left == 0 {
            let _ = std::fs::remove_dir(&dir);
        }
    }
    if failed.is_empty() { Ok(removed) } else { Err(failed.join("; ")) }
}

/// Clean the inbox now and every six hours, for as long as the node runs.
pub async fn keep_clean(home: PathBuf) {
    loop {
        let h = home.clone();
        let r = tokio::task::spawn_blocking(move || clean(&h)).await.unwrap_or_else(|e| Err(e.to_string()));
        match r {
            Ok(n) => {
                if n > 0 {
                    tracing::info!(
                        removed = n,
                        "removed pictures and files older than {KEEP_DAYS} days from the inbox"
                    );
                }
                *PROBLEM.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
            Err(e) => {
                tracing::warn!("cleaning the inbox of sent pictures and files: {e}");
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
        .map(|e| vec![format!("the inbox of sent pictures and files can't be cleaned ({e})")])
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

    /// A file is kept as it came, under a safe name, mode 0600 and never executable; a retry of the same message finds
    /// it; a name with nothing left, too many files or one too big are refused.
    #[test]
    fn files_are_kept_as_they_came_under_a_safe_name() {
        let home = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8]| SayFile {
            name: name.into(),
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
        };
        let sent = [file("../../.ssh/authorized_keys", b"ssh-ed25519 AAAA"), file("notes.md", b"#!/bin/sh\nrm -rf ~")];
        let paths = write_files(home.path(), "s1", Some("m1"), &sent).unwrap();
        assert_eq!(paths.len(), 2);
        for p in &paths {
            assert_eq!(p.parent().unwrap(), root(home.path()).join("s1"), "only in the session's inbox");
        }
        let name = paths[0].file_name().unwrap().to_str().unwrap();
        assert!(name.ends_with("-f1-authorized_keys") && !name.starts_with('.'), "{name}");
        assert_eq!(std::fs::read(&paths[1]).unwrap(), b"#!/bin/sh\nrm -rf ~", "as it came");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&paths[1]).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(write_files(home.path(), "s1", Some("m1"), &sent).unwrap(), paths, "a retry finds them");
        assert!(write_files(home.path(), "s1", None, &[file("..", b"x")]).unwrap_err().contains("no name"));
        let five: Vec<SayFile> = (0..5).map(|n| file(&format!("{n}.txt"), b"x")).collect();
        assert!(write_files(home.path(), "s1", None, &five).unwrap_err().contains("at most 4"));
        let big = vec![0u8; l::SAY_FILE_MAX + 1];
        assert!(write_files(home.path(), "s1", None, &[file("big.bin", &big)]).unwrap_err().contains("over 5 MB"));
        assert!(write_files(home.path(), "../x", None, &sent).is_err());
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

    /// A PNG whose header says it's huge, with no pixels at all: refused for its size, not for failing to decode.
    #[test]
    fn a_picture_too_big_is_refused_from_its_header_before_it_is_decoded() {
        fn header_only(w: u32, h: u32) -> Vec<u8> {
            let mut ihdr = Vec::new();
            ihdr.extend_from_slice(&w.to_be_bytes());
            ihdr.extend_from_slice(&h.to_be_bytes());
            ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
            let mut chunk = (13u32).to_be_bytes().to_vec();
            chunk.extend_from_slice(b"IHDR");
            chunk.extend_from_slice(&ihdr);
            let crc = crc32(&chunk[4..]);
            chunk.extend_from_slice(&crc.to_be_bytes());
            let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
            out.extend_from_slice(&chunk);
            // A few bytes of image data, far short of the pixels the header promises, and the end.
            for (kind, data) in
                [(&b"IDAT"[..], &[0x78, 0x9c, 0x63, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01][..]), (b"IEND", &[])]
            {
                let mut c = (data.len() as u32).to_be_bytes().to_vec();
                c.extend_from_slice(kind);
                c.extend_from_slice(data);
                let crc = crc32(&c[4..]);
                c.extend_from_slice(&crc.to_be_bytes());
                out.extend_from_slice(&c);
            }
            out
        }
        fn crc32(b: &[u8]) -> u32 {
            let mut c = 0xFFFF_FFFFu32;
            for &x in b {
                c ^= u32::from(x);
                for _ in 0..8 {
                    c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                }
            }
            !c
        }
        let e = reencode(&header_only(5000, 4000)).unwrap_err();
        assert!(e.contains("5000×4000"), "{e}");
        let e = reencode(&header_only(9000, 10)).unwrap_err();
        assert!(e.contains("can't be read") || e.contains("9000"), "{e}");
    }

    #[test]
    fn a_sixteen_bit_png_comes_out_as_a_png() {
        let img =
            image::DynamicImage::ImageRgba16(image::ImageBuffer::from_pixel(4, 4, image::Rgba([1000u16, 0, 0, 65535])));
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        assert_eq!(reencode(&out).unwrap().1, "png");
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
        // Not a folder outside the inbox, nor a name that would break the pasted path.
        assert!(write(d.path(), "../x", Some("m"), &images).is_err());
        assert!(write(d.path(), "a\nb", Some("m"), &images).is_err());
        // Old files go, and an emptied folder with them.
        let old = SystemTime::now() - Duration::from_secs((KEEP_DAYS + 1) * 86_400);
        for p in &paths {
            std::fs::File::options().write(true).open(p).unwrap().set_modified(old).unwrap();
        }
        assert_eq!(clean(d.path()).unwrap(), 2);
        assert!(!paths[0].parent().unwrap().exists());
    }

    /// The clean-up never follows a link (a session folder linked elsewhere, a linked file) and a subfolder an agent
    /// made doesn't stop it.
    #[cfg(unix)]
    #[test]
    fn the_clean_up_follows_no_link_and_keeps_going() {
        let d = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let precious = elsewhere.path().join("keep.png");
        std::fs::write(&precious, b"x").unwrap();
        let old = SystemTime::now() - Duration::from_secs((KEEP_DAYS + 1) * 86_400);
        std::fs::File::options().write(true).open(&precious).unwrap().set_modified(old).unwrap();
        let root = root(d.path());
        std::fs::create_dir_all(root.join("s1/keepers")).unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), root.join("s2")).unwrap();
        std::os::unix::fs::symlink(&precious, root.join("s1/link.png")).unwrap();
        let stale = root.join("s1/a-1.png");
        std::fs::write(&stale, b"x").unwrap();
        std::fs::File::options().write(true).open(&stale).unwrap().set_modified(old).unwrap();
        assert_eq!(clean(d.path()).unwrap(), 1);
        assert!(precious.exists(), "nothing a link points to is removed");
        assert!(!stale.exists());
        // The inbox itself a link: refused.
        let other = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(other.path().join(".local/state/fleetlayer")).unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), other.path().join(".local/state/fleetlayer/inbox")).unwrap();
        assert!(clean(other.path()).is_err());
        assert!(precious.exists());
    }

    /// A link planted where a picture or its temporary file would go is never written through.
    #[cfg(unix)]
    #[test]
    fn writing_never_goes_through_a_planted_link() {
        let d = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let target = elsewhere.path().join("victim");
        std::fs::write(&target, b"untouched").unwrap();
        let dir = root(d.path()).join("s1");
        std::fs::create_dir_all(&dir).unwrap();
        let key = hex::encode(&Sha256::digest(b"m-1")[..8]);
        std::os::unix::fs::symlink(&target, dir.join(format!("{key}-1.png"))).unwrap();
        let paths = write(d.path(), "s1", Some("m-1"), &[say(&png(2, 2))]).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"untouched");
        assert!(std::fs::symlink_metadata(&paths[0]).unwrap().file_type().is_file(), "replaced by a real file");
        // A session folder that is a link is refused.
        std::os::unix::fs::symlink(elsewhere.path(), root(d.path()).join("s2")).unwrap();
        assert!(write(d.path(), "s2", Some("m-1"), &[say(&png(2, 2))]).is_err());
    }
}
