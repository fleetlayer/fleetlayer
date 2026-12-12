//! A review of one of a page's audio or video files: comments at moments, over ranges or on places marked on a video's
//! frame, sent to the page's session as one chat message (sc-12396). The browser keeps the comments as drafts until
//! the person sends them; the server checks them and writes the words the agent reads, so every review reads the same.

use serde::{Deserialize, Serialize};

use crate::render::Media;

/// The most comments one review sends.
pub const MAX_COMMENTS: usize = 50;
/// The most characters one comment holds.
pub const MAX_COMMENT: usize = 2_000;
/// Where a mark's corners are: thousandths of the frame's width and height, from its top left.
const FRAME: u16 = 1_000;

/// A review: the file and its comments, in the order the person left them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    /// The media file, as the page's Markdown names it (relative to the page's folder).
    pub file: String,
    pub comments: Vec<Comment>,
    /// Its round: 1 for the file's first review in the page's chat, counting up. Set by the service; 0 in a review
    /// sent before rounds were counted, whose round is its place among the file's reviews.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub round: u32,
    /// The cut it's about: the file's content hash in the page's history when it was sent. Set by the service; a
    /// newer cut of the file has another, and the history still has this one's bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut: Option<String>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// What a reply marked done: comments of one round of a file's review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Marked {
    pub file: String,
    pub round: u32,
    /// Their numbers, from 1, in order.
    pub comments: Vec<u32>,
}

/// One comment of a review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    /// Where it's about, in milliseconds from the start; none for the whole file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
    /// A range's end, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<u64>,
    /// A place marked on the video's frame at `at`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<Mark>,
    /// The picture of the marked frame, with the mark drawn on it: its number among the message's pictures, from 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<usize>,
    pub text: String,
    /// The page's agent marked it done (`fleetlayer pages reply --done`). Set only by the service.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub done: bool,
}

/// A place on a video's frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mark {
    pub shape: Shape,
    /// Its box, in thousandths of the frame: a point's has no width or height.
    pub x: u16,
    pub y: u16,
    #[serde(default)]
    pub w: u16,
    #[serde(default)]
    pub h: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shape {
    Point,
    Box,
    Circle,
}

/// Whether `file` may be reviewed from its page: a plain path inside the page's folder, never above it or absolute.
pub fn plain_path(file: &str) -> bool {
    !file.is_empty()
        && file.len() <= 300
        && !file.starts_with('/')
        && !file.contains('\\')
        && !file.contains("://")
        && file.split('/').all(|p| !p.is_empty() && p != "." && p != "..")
        && !file.chars().any(char::is_control)
}

/// Check a review of a file of kind `media` that comes with `pictures` pictures: each picture belongs to one marked
/// comment, in order, and every number is in range.
pub fn check(r: &Review, media: Media, pictures: usize) -> Result<(), String> {
    if r.comments.is_empty() {
        return Err("A review needs at least one comment.".into());
    }
    if r.comments.len() > MAX_COMMENTS {
        return Err(format!("A review sends at most {MAX_COMMENTS} comments: send the rest in another."));
    }
    let mut next_picture = 1;
    for (i, c) in r.comments.iter().enumerate() {
        let n = i + 1;
        let text = c.text.trim();
        if text.is_empty() {
            return Err(format!("Comment {n} has no words."));
        }
        if text.chars().count() > MAX_COMMENT {
            return Err(format!("Comment {n} is longer than {MAX_COMMENT} characters."));
        }
        match (c.at, c.end) {
            (None, Some(_)) => return Err(format!("Comment {n} has an end but no start.")),
            (Some(a), Some(b)) if b <= a => return Err(format!("Comment {n} ends before it starts.")),
            _ => {}
        }
        if let Some(m) = &c.mark {
            if media != Media::Video {
                return Err(format!("Comment {n} marks a place, which only a video has."));
            }
            if c.at.is_none() {
                return Err(format!("Comment {n} marks a place but not the moment it's at."));
            }
            // Widened, so a huge width can't wrap round to look inside the frame.
            let inside = u32::from(m.x) + u32::from(m.w) <= u32::from(FRAME)
                && u32::from(m.y) + u32::from(m.h) <= u32::from(FRAME);
            let sized = (m.shape == Shape::Point) == (m.w == 0 && m.h == 0);
            if !inside || !sized {
                return Err(format!("Comment {n}'s mark isn't on the frame."));
            }
        }
        match c.picture {
            None => {}
            Some(_) if c.mark.is_none() => return Err(format!("Comment {n} has a picture but no mark.")),
            Some(p) if p != next_picture => return Err(format!("Comment {n}'s picture isn't the next one sent.")),
            Some(_) => next_picture += 1,
        }
    }
    if next_picture - 1 != pictures {
        return Err("Each picture with a review belongs to one marked comment.".into());
    }
    Ok(())
}

/// Whether `r` reviews one of page `folder`'s own audio or video files, with one picture per marked frame and nothing
/// else attached.
pub fn check_file(
    dir: &std::path::Path,
    folder: &str,
    r: &Review,
    quoting: bool,
    pictures: usize,
    files: usize,
) -> Result<(), String> {
    if quoting {
        return Err("A review is about its file, not a passage of the page.".into());
    }
    if files > 0 {
        return Err("A review sends only the pictures of its marked frames.".into());
    }
    let media = crate::render::media_kind(&r.file)
        .filter(|_| plain_path(&r.file))
        .ok_or("Only an audio or video file in the page's folder can be reviewed.")?;
    if crate::space::open_page_file(dir, folder, &r.file).is_none() {
        return Err(format!("{} isn't in this page's folder any more.", r.file));
    }
    check(r, media, pictures)
}

/// A review as the browser sent it, made the service's own: what only the service sets (its round, its cut, what's
/// done) is cleared, and its cut is `cut`. The round is counted when it's kept.
pub fn stamp(r: &mut Review, cut: Option<String>) {
    r.round = 0;
    r.cut = cut;
    for c in &mut r.comments {
        c.done = false;
    }
}

/// Each review of `file` among `reviews` (a page's chat, oldest first, each with whether it reached the agent) with
/// its round: its own, or, for one sent before rounds were counted, its place among the file's reviews.
pub fn rounds<'a>(reviews: impl Iterator<Item = (usize, &'a Review)>, file: &str) -> Vec<(usize, u32)> {
    let mut out: Vec<(usize, u32)> = vec![];
    for (i, r) in reviews.filter(|(_, r)| r.file == file) {
        let before = out.last().map_or(0, |l| l.1);
        out.push((i, if r.round > 0 { r.round } else { before + 1 }));
    }
    out
}

/// Marks comments `comments` (numbers from 1) of `r`, round `round` of its file, done.
pub fn mark(r: &mut Review, round: u32, comments: &[u32]) -> Result<Marked, String> {
    let n = r.comments.len();
    let mut numbers = comments.to_vec();
    numbers.sort_unstable();
    numbers.dedup();
    if let Some(bad) = numbers.iter().find(|c| **c == 0 || **c as usize > n) {
        let has = if n == 1 { "1 comment".to_string() } else { format!("{n} comments") };
        return Err(format!("round {round} of {} has {has}, so there's no comment {bad}", r.file));
    }
    for c in &numbers {
        r.comments[*c as usize - 1].done = true;
    }
    Ok(Marked { file: r.file.clone(), round, comments: numbers })
}

/// A moment as the agent reads it: `0:12.4`, or `1:02:03.0` past an hour.
pub fn time(ms: u64) -> String {
    let tenths = ms / 100;
    let (h, m, s, t) = (tenths / 36_000, tenths / 600 % 60, tenths / 10 % 60, tenths % 10);
    if h > 0 { format!("{h}:{m:02}:{s:02}.{t}") } else { format!("{m}:{s:02}.{t}") }
}

fn percent(thousandths: u16) -> String {
    let p = f64::from(thousandths) / 10.0;
    if p.fract() == 0.0 { format!("{p:.0}%") } else { format!("{p:.1}%") }
}

/// Where a comment is, in words: `0:12.4`, `0:20.0–0:24.5`, or `the whole file`, then the mark and its picture.
pub fn place(c: &Comment) -> String {
    let mut out = match (c.at, c.end) {
        (Some(a), Some(b)) => format!("{}–{}", time(a), time(b)),
        (Some(a), None) => time(a),
        _ => "the whole file".into(),
    };
    if let Some(m) = &c.mark {
        out.push_str(&match m.shape {
            Shape::Point => format!(", point at x {}, y {}", percent(m.x), percent(m.y)),
            Shape::Box | Shape::Circle => format!(
                ", {} at x {}–{}, y {}–{}",
                if m.shape == Shape::Box { "box" } else { "circle" },
                percent(m.x),
                percent(m.x + m.w),
                percent(m.y),
                percent(m.y + m.h)
            ),
        });
    }
    if let Some(p) = c.picture {
        out.push_str(&format!(" (picture {p})"));
    }
    out
}

/// What the agent reads after the line's head: the person's note, if any, then each comment on a line of its own.
pub fn said(note: &str, r: &Review) -> String {
    let mut out = String::new();
    if !note.trim().is_empty() {
        out.push_str(note.trim());
        out.push('\n');
    }
    for (i, c) in r.comments.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&format!("{}. {}: {}", i + 1, place(c), c.text.trim()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(at: Option<u64>, end: Option<u64>, text: &str) -> Comment {
        Comment { at, end, mark: None, picture: None, text: text.into(), done: false }
    }

    fn boxed(at: u64, shape: Shape, (x, y, w, h): (u16, u16, u16, u16), picture: Option<usize>) -> Comment {
        Comment {
            at: Some(at),
            end: None,
            mark: Some(Mark { shape, x, y, w, h }),
            picture,
            text: "Here".into(),
            done: false,
        }
    }

    #[test]
    fn a_review_reads_as_one_comment_a_line() {
        let r = Review {
            file: "cut-3.mp4".into(),
            round: 0,
            cut: None,
            comments: vec![
                comment(Some(12_400), None, "Too fast."),
                comment(Some(20_000), Some(24_550), "Cut this."),
                boxed(31_000, Shape::Box, (200, 300, 250, 300), Some(1)),
                boxed(40_000, Shape::Point, (425, 180, 0, 0), None),
                comment(None, None, "Music is too loud throughout."),
            ],
        };
        assert_eq!(check(&r, Media::Video, 1), Ok(()));
        assert_eq!(
            said("Second pass.", &r),
            "Second pass.\n1. 0:12.4: Too fast.\n2. 0:20.0–0:24.5: Cut this.\n\
             3. 0:31.0, box at x 20%–45%, y 30%–60% (picture 1): Here\n4. 0:40.0, point at x 42.5%, y 18%: Here\n\
             5. the whole file: Music is too loud throughout."
        );
        assert_eq!(time(3_723_000), "1:02:03.0");
    }

    #[test]
    fn a_review_that_doesnt_add_up_is_refused() {
        let one = |c: Comment| Review { file: "a.mp4".into(), round: 0, cut: None, comments: vec![c] };
        let refused = |r: Review, media, pictures| check(&r, media, pictures).unwrap_err();
        assert!(
            refused(Review { file: "a.mp4".into(), round: 0, cut: None, comments: vec![] }, Media::Video, 0)
                .contains("at least one")
        );
        assert!(refused(one(comment(Some(5), Some(5), "x")), Media::Video, 0).contains("ends before"));
        assert!(refused(one(comment(None, Some(5), "x")), Media::Video, 0).contains("no start"));
        assert!(refused(one(comment(Some(5), None, "  ")), Media::Video, 0).contains("no words"));
        let mark = boxed(1, Shape::Box, (900, 0, 200, 10), None);
        assert!(refused(one(mark), Media::Video, 0).contains("isn't on the frame"));
        // A width that would wrap a u16 round to inside the frame is still off the frame.
        let wraps = boxed(1, Shape::Box, (1000, 0, 64_536, 10), None);
        assert!(refused(one(wraps), Media::Video, 0).contains("isn't on the frame"));
        let point_with_size = boxed(1, Shape::Point, (10, 10, 5, 0), None);
        assert!(refused(one(point_with_size), Media::Video, 0).contains("isn't on the frame"));
        assert!(refused(one(boxed(1, Shape::Box, (0, 0, 10, 10), None)), Media::Audio, 0).contains("only a video"));
        // Pictures: one per marked comment, numbered in order, none spare.
        assert!(refused(one(boxed(1, Shape::Box, (0, 0, 10, 10), Some(2))), Media::Video, 2).contains("next one"));
        assert!(refused(one(boxed(1, Shape::Box, (0, 0, 10, 10), None)), Media::Video, 1).contains("belongs to one"));
        let pictured = Comment { picture: Some(1), ..comment(Some(1), None, "x") };
        assert!(refused(one(pictured), Media::Video, 1).contains("no mark"));
        let many = Review {
            file: "a.mp3".into(),
            round: 0,
            cut: None,
            comments: vec![comment(None, None, "x"); MAX_COMMENTS + 1],
        };
        assert!(refused(many, Media::Audio, 0).contains("at most"));
    }

    #[test]
    fn a_review_is_of_one_of_the_pages_own_media_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("2026-12-12-cut")).unwrap();
        std::fs::write(dir.path().join("2026-12-12-cut/cut.mp4"), b"video").unwrap();
        std::fs::write(dir.path().join("2026-12-12-cut/notes.txt"), b"text").unwrap();
        let review =
            |file: &str| Review { file: file.into(), round: 0, cut: None, comments: vec![comment(Some(1), None, "x")] };
        let check = |r: &Review, quoting, pictures, files| {
            check_file(dir.path(), "2026-12-12-cut", r, quoting, pictures, files)
        };
        assert_eq!(check(&review("cut.mp4"), false, 0, 0), Ok(()));
        assert!(check(&review("gone.mp4"), false, 0, 0).unwrap_err().contains("isn't in this page's folder"));
        assert!(check(&review("notes.txt"), false, 0, 0).unwrap_err().contains("Only an audio or video"));
        assert!(
            check(&review("../2026-12-12-cut/cut.mp4"), false, 0, 0).unwrap_err().contains("Only an audio or video")
        );
        assert!(check(&review("cut.mp4"), true, 0, 0).unwrap_err().contains("not a passage"));
        assert!(check(&review("cut.mp4"), false, 0, 1).unwrap_err().contains("only the pictures"));
    }

    #[test]
    fn rounds_count_up_per_file_and_older_reviews_take_their_place() {
        let r = |file: &str, round| Review { file: file.into(), round, cut: None, comments: vec![] };
        let chat = [r("a.mp4", 0), r("b.mp3", 0), r("a.mp4", 0), r("a.mp4", 3), r("b.mp3", 2)];
        assert_eq!(rounds(chat.iter().enumerate(), "a.mp4"), vec![(0, 1), (2, 2), (3, 3)]);
        assert_eq!(rounds(chat.iter().enumerate(), "b.mp3"), vec![(1, 1), (4, 2)]);
        assert!(rounds(chat.iter().enumerate(), "c.mp4").is_empty());
    }

    #[test]
    fn marking_done_takes_the_reviews_own_numbers() {
        let mut r = Review {
            file: "cut.mp4".into(),
            round: 2,
            cut: None,
            comments: vec![comment(Some(1), None, "a"), comment(Some(2), None, "b"), comment(None, None, "c")],
        };
        let m = mark(&mut r, 2, &[3, 1, 3]).unwrap();
        assert_eq!(m, Marked { file: "cut.mp4".into(), round: 2, comments: vec![1, 3] });
        assert_eq!(r.comments.iter().map(|c| c.done).collect::<Vec<_>>(), [true, false, true]);
        assert_eq!(mark(&mut r, 2, &[4]).unwrap_err(), "round 2 of cut.mp4 has 3 comments, so there's no comment 4");
        assert!(mark(&mut r, 2, &[0]).is_err());
        // What the browser sends can't arrive done, or claim a round or a cut.
        let mut sent = r.clone();
        stamp(&mut sent, Some("ab".into()));
        assert_eq!((sent.round, sent.cut.as_deref()), (0, Some("ab")));
        assert!(sent.comments.iter().all(|c| !c.done));
    }

    #[test]
    fn only_a_plain_path_inside_the_folder_is_reviewed() {
        for ok in ["clip.mp4", "cuts/cut 3.webm"] {
            assert!(plain_path(ok), "{ok}");
        }
        for bad in
            ["", "/etc/x.mp4", "../other/x.mp4", "a/../../x.mp4", "./x.mp4", "a//b.mp4", "https://x/y.mp4", "a\\b.mp4"]
        {
            assert!(!plain_path(bad), "{bad}");
        }
    }
}
