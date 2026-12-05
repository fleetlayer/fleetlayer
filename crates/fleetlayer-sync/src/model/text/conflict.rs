//! Fleetlayer: whether two edits of one text touch the same lines. Lockbook's text merge always succeeds, so two
//! rewrites of one line were interleaved word by word into a line neither side wrote. Sync now checks first and, when
//! the edits overlap, keeps both versions instead (the merge fails, as it does for a type with no merge). Where a
//! second copy can't go (a device that may write a shared document but not its folder), [with_markers] keeps both
//! versions in the document, between conflict markers.

use similar::{DiffOp, DiffableStr, TextDiff};
use std::ops::Range;

/// One change an edit made, in lines of the base text: the base lines it replaced (empty for an insertion before
/// `range.start`) and the lines it put there.
#[derive(Debug, PartialEq, Eq)]
struct Change<'a> {
    range: Range<usize>,
    lines: Vec<&'a str>,
}

fn changes<'a>(base: &'a str, edited: &'a str) -> Vec<Change<'a>> {
    // the same lines TextDiff splits into, borrowed from `edited` rather than from the diff
    let new_lines: Vec<&str> = edited.tokenize_lines();
    TextDiff::from_lines(base, edited)
        .ops()
        .iter()
        .filter_map(|op| match *op {
            DiffOp::Equal { .. } => None,
            DiffOp::Delete { old_index, old_len, .. } => {
                Some(Change { range: old_index..old_index + old_len, lines: vec![] })
            }
            DiffOp::Insert { old_index, new_index, new_len } => Some(Change {
                range: old_index..old_index,
                lines: new_lines[new_index..new_index + new_len].to_vec(),
            }),
            DiffOp::Replace { old_index, old_len, new_index, new_len } => Some(Change {
                range: old_index..old_index + old_len,
                lines: new_lines[new_index..new_index + new_len].to_vec(),
            }),
        })
        .collect()
}

/// Whether two changes to the base would land on the same lines: they replace overlapping lines, or one inserts lines
/// inside lines the other replaces. Changes on neighbouring lines don't overlap, and nor do two insertions at the same
/// place (two appends to a log): the merge keeps both.
fn overlap(a: &Change, b: &Change) -> bool {
    let (a, b) = (&a.range, &b.range);
    match (a.is_empty(), b.is_empty()) {
        (true, true) => false,
        (true, false) => b.start < a.start && a.start < b.end,
        (false, true) => a.start < b.start && b.start < a.end,
        (false, false) => a.start < b.end && b.start < a.end,
    }
}

/// Whether `local` and `remote`, two edits of `base`, changed the same lines differently. The same change made on both
/// sides isn't a conflict.
pub fn conflicts(base: &str, local: &str, remote: &str) -> bool {
    if local == remote || local == base || remote == base {
        return false;
    }
    let ours = changes(base, local);
    let theirs = changes(base, remote);
    ours.iter()
        .any(|a| theirs.iter().any(|b| overlap(a, b) && a != b))
}

/// `local` and `remote` merged line by line, every region both changed differently kept as both versions between
/// conflict markers, `local`'s first:
///
/// ```text
/// <<<<<<< this device
/// local's lines
/// =======
/// remote's lines
/// >>>>>>> another device
/// ```
pub fn with_markers(base: &str, local: &str, remote: &str) -> String {
    let base_lines: Vec<&str> = base.tokenize_lines();
    let mut all: Vec<(bool, Change)> = changes(base, local)
        .into_iter()
        .map(|change| (true, change))
        .chain(
            changes(base, remote)
                .into_iter()
                .map(|change| (false, change)),
        )
        .collect();
    all.sort_by_key(|(local, change)| (change.range.start, change.range.end, !*local));

    // changes that overlap, directly or through another, form one region
    let mut regions: Vec<Vec<(bool, Change)>> = vec![];
    for (side, change) in all {
        match regions.last_mut() {
            Some(region)
                if region
                    .iter()
                    .any(|(_, other)| overlap(other, &change) || *other == change) =>
            {
                region.push((side, change))
            }
            _ => regions.push(vec![(side, change)]),
        }
    }

    let mut out = String::new();
    let mut at = 0;
    for region in regions {
        let start = region
            .iter()
            .map(|(_, change)| change.range.start)
            .min()
            .unwrap_or(at);
        let end = region
            .iter()
            .map(|(_, change)| change.range.end)
            .max()
            .unwrap_or(at);
        out.extend(base_lines[at.min(start)..start].iter().copied());
        let version = |local: bool| {
            let mut text = String::new();
            let mut line = start;
            for (_, change) in region.iter().filter(|(side, _)| *side == local) {
                text.extend(base_lines[line..change.range.start].iter().copied());
                text.extend(change.lines.iter().copied());
                line = change.range.end;
            }
            text.extend(base_lines[line..end].iter().copied());
            text
        };
        let (ours, theirs) = (version(true), version(false));
        let both = region.iter().any(|(side, _)| *side) && region.iter().any(|(side, _)| !*side);
        if !both || ours == theirs {
            out.push_str(if region.iter().any(|(side, _)| *side) { &ours } else { &theirs });
        } else {
            out.push_str("<<<<<<< this device\n");
            push_line_ended(&mut out, &ours);
            out.push_str("=======\n");
            push_line_ended(&mut out, &theirs);
            out.push_str(">>>>>>> another device\n");
        }
        at = end.max(at);
    }
    out.extend(base_lines[at.min(base_lines.len())..].iter().copied());
    out
}

fn push_line_ended(out: &mut String, text: &str) {
    out.push_str(text);
    if !text.is_empty() && !text.ends_with('\n') {
        out.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::{conflicts, with_markers};

    const BASE: &str = "one\ntwo\nthree\nfour\nfive\n";

    #[test]
    fn edits_on_different_lines_dont_conflict() {
        let local = "one\nTWO\nthree\nfour\nfive\n";
        let remote = "one\ntwo\nthree\nfour\nFIVE\n";
        assert!(!conflicts(BASE, local, remote));
    }

    #[test]
    fn edits_on_neighbouring_lines_dont_conflict() {
        let local = "one\nTWO\nthree\nfour\nfive\n";
        let remote = "one\ntwo\nTHREE\nfour\nfive\n";
        assert!(!conflicts(BASE, local, remote));
    }

    #[test]
    fn two_rewrites_of_one_line_conflict() {
        let local = "one\ntwo\nthree, one way\nfour\nfive\n";
        let remote = "one\ntwo\nthree, another way\nfour\nfive\n";
        assert!(conflicts(BASE, local, remote));
    }

    #[test]
    fn the_same_rewrite_on_both_sides_doesnt_conflict() {
        let both = "one\ntwo\nthree, one way\nfour\nfive\n";
        let local = "one\ntwo\nthree, one way\nfour\nfive\nsix\n";
        assert!(!conflicts(BASE, local, both));
    }

    #[test]
    fn a_rewrite_and_a_delete_of_one_line_conflict() {
        let local = "one\ntwo\nthree, rewritten\nfour\nfive\n";
        let remote = "one\ntwo\nfour\nfive\n";
        assert!(conflicts(BASE, local, remote));
    }

    #[test]
    fn appends_dont_conflict() {
        assert!(!conflicts(BASE, &format!("{BASE}six\n"), &format!("{BASE}seven\n")));
        assert!(!conflicts(BASE, &format!("{BASE}six\n"), "ONE\ntwo\nthree\nfour\nfive\n"));
    }

    #[test]
    fn markers_hold_both_rewrites_and_the_rest_merges() {
        let local = "ONE\ntwo\nthree, one way\nfour\nfive\n";
        let remote = "one\ntwo\nthree, another way\nfour\nfive\nsix\n";
        assert_eq!(
            with_markers(BASE, local, remote),
            "ONE\ntwo\n<<<<<<< this device\nthree, one way\n=======\nthree, another way\n>>>>>>> another device\n\
             four\nfive\nsix\n"
        );
    }

    #[test]
    fn markers_around_a_rewrite_and_a_delete() {
        let local = "one\ntwo\nthree, rewritten\nfour\nfive\n";
        let remote = "one\ntwo\nfour\nfive\n";
        assert_eq!(
            with_markers(BASE, local, remote),
            "one\ntwo\n<<<<<<< this device\nthree, rewritten\n=======\n>>>>>>> another device\nfour\nfive\n"
        );
    }

    #[test]
    fn markers_end_lines_the_texts_left_open() {
        assert_eq!(
            with_markers("a", "b", "c"),
            "<<<<<<< this device\nb\n=======\nc\n>>>>>>> another device\n"
        );
    }

    #[test]
    fn with_no_conflict_markers_merge_like_a_merge() {
        let local = "one\nTWO\nthree\nfour\nfive\n";
        let remote = "one\ntwo\nthree\nfour\nFIVE\n";
        assert_eq!(with_markers(BASE, local, remote), "one\nTWO\nthree\nfour\nFIVE\n");
    }

    #[test]
    fn an_insertion_inside_a_rewritten_block_conflicts() {
        let local = "one\ntwo\nthree\nthree and a half\nfour\nfive\n";
        let remote = "one\ntwo\nTHREE\nFOUR\nfive\n";
        assert!(conflicts(BASE, local, remote));
    }

    #[test]
    fn untouched_sides_never_conflict() {
        assert!(!conflicts(BASE, BASE, "anything"));
        assert!(!conflicts(BASE, "anything", BASE));
        assert!(!conflicts(BASE, "same", "same"));
    }
}
