//! Generate one review at a time. Keep row numbers independent of the chosen
//! layout so toggling split view never needs another Git process.
use anyhow::Result;
use std::path::Path;

use super::repo::{self, File};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Source {
    File(File),
    Commit(String),
    Compare(String),
    Stash(String),
    Pull { github: String, number: u64 },
}

impl Source {
    pub fn title(&self) -> String {
        match self {
            Self::File(f) => f.label(),
            Self::Commit(id) => format!("Commit {}", &id[..8]),
            Self::Compare(reference) => format!(
                "HEAD vs {}",
                reference
                    .trim_start_matches("refs/heads/")
                    .trim_start_matches("refs/remotes/")
            ),
            Self::Stash(id) => format!("Stash {}", &id[..8]),
            Self::Pull { number, .. } => format!("Pull request #{number}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    File,
    Hunk,
    Add,
    Delete,
    Context,
    Note,
}

#[derive(Debug)]
pub(super) struct Line {
    pub kind: Kind,
    pub text: String,
    pub left: Option<u32>,
    pub right: Option<u32>,
}

#[derive(Debug, Default)]
pub(super) struct Review {
    pub raw: String,
    pub truncated: bool,
    pub lines: Vec<Line>,
    pub split: Vec<(Option<usize>, Option<usize>)>,
    pub added: usize,
    pub removed: usize,
}

pub(super) fn load(root: &Path, source: &Source, ignore_spaces: bool) -> Result<Review> {
    if let Source::Pull { github, number } = source {
        let (raw, truncated) = repo::patch(
            root,
            "gh",
            &["pr", "diff", &number.to_string(), "--repo", github, "--color", "never"],
            false,
        )?;
        return Ok(parse(raw, truncated, true));
    }
    let range;
    let mut args = match source {
        Source::File(_) => vec!["diff"],
        Source::Commit(_) => vec!["show", "--format=", "--first-parent", "--diff-merges=first-parent"],
        Source::Compare(_) => vec!["diff"],
        Source::Stash(_) => vec!["stash", "show", "--include-untracked", "-p"],
        Source::Pull { .. } => unreachable!(),
    };
    args.extend(["--no-color", "--no-ext-diff", "--no-textconv", "--unified=4"]);
    if ignore_spaces {
        args.push("-w");
    }
    let mut no_index = false;
    match source {
        Source::File(f) if f.reserved() => anyhow::bail!("{}", f.reserved_message()),
        Source::File(f) if f.kind == '?' => {
            no_index = true;
            args.extend(["--no-index", "--", "/dev/null", &f.path]);
        }
        Source::File(f) => {
            if f.staged {
                args.push("--cached");
            }
            args.push("--");
            args.extend(f.paths());
        }
        Source::Compare(reference) => {
            range = format!("{reference}...HEAD");
            args.extend([&range, "--"]);
        }
        Source::Commit(id) => args.extend([id, "--"]),
        Source::Stash(id) => args.push(id),
        Source::Pull { .. } => unreachable!(),
    }
    let (raw, truncated) = repo::patch(root, "git", &args, no_index)?;
    Ok(parse(raw, truncated, !matches!(source, Source::File(_))))
}

fn start(range: &str) -> Option<u32> {
    range.get(1..)?.split(',').next()?.parse().ok()
}

fn parse(raw: String, truncated: bool, show_names: bool) -> Review {
    let mut review = Review {
        raw,
        truncated,
        ..Review::default()
    };
    let mut hunk = false;
    let (mut left, mut right) = (0u32, 0u32);
    let mut count = 0;
    for row in review.raw.lines() {
        if review.lines.len() >= 40_000 {
            review.truncated = true;
            break;
        }
        let mut text = row;
        let mut old = None;
        let mut new = None;
        let kind = if row.starts_with("diff --") {
            hunk = false;
            count += 1;
            text = row.split_once(" b/").map_or(row, |(_, name)| name);
            Kind::File
        } else if row.starts_with("@@ ") {
            let mut words = row.split_whitespace().skip(1);
            left = words.next().and_then(start).unwrap_or(0);
            right = words.next().and_then(start).unwrap_or(0);
            hunk = true;
            Kind::Hunk
        } else if hunk && row.starts_with([' ', '-', '+']) {
            text = &row[1..];
            if !row.starts_with('+') {
                old = Some(left);
                left = left.saturating_add(1);
            }
            if !row.starts_with('-') {
                new = Some(right);
                right = right.saturating_add(1);
            }
            match row.as_bytes()[0] {
                b'+' => {
                    review.added += 1;
                    Kind::Add
                }
                b'-' => {
                    review.removed += 1;
                    Kind::Delete
                }
                _ => Kind::Context,
            }
        } else if row.starts_with("index ") || row.starts_with("--- ") || row.starts_with("+++ ") {
            continue;
        } else {
            Kind::Note
        };
        let mut text = text.replace('\t', "    ");
        if text.len() > 8192 {
            text.truncate(text.floor_char_boundary(8192));
            text.push('…');
            review.truncated = true;
        }
        review.lines.push(Line {
            kind,
            text,
            left: old,
            right: new,
        });
    }
    if !show_names && count == 1 && review.lines.len() > 1 && review.lines[0].kind == Kind::File {
        review.lines.remove(0);
    }
    let mut i = 0;
    while i < review.lines.len() {
        let kind = review.lines[i].kind;
        if kind == Kind::Delete || kind == Kind::Add {
            let before = i;
            while review.lines.get(i).is_some_and(|l| l.kind == Kind::Delete) {
                i += 1;
            }
            let after = i;
            while review.lines.get(i).is_some_and(|l| l.kind == Kind::Add) {
                i += 1;
            }
            for n in 0..(after - before).max(i - after) {
                review.split.push((
                    (before + n < after).then_some(before + n),
                    (after + n < i).then_some(after + n),
                ));
            }
        } else {
            review.split.push((Some(i), Some(i)));
            i += 1;
        }
    }
    review
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pairs_changed_lines_and_keeps_markers_inside_a_hunk() {
        let diff = parse(
            "diff --git a/example b/example\n--- a/example\n+++ b/example\n@@ -2,3 +2,2 @@\n--- old\n-second\n+++ new\n same\n"
                .into(),
            false,
            false,
        );
        assert_eq!((diff.added, diff.removed), (1, 2));
        assert_eq!(diff.split[1], (Some(1), Some(3)));
        assert_eq!(diff.split[2], (Some(2), None));
        assert_eq!((diff.lines[4].left, diff.lines[4].right), (Some(4), Some(3)));
    }
}
