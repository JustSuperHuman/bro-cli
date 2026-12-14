//! Search the text shown by the conversation, including history and collapsed content.

use super::{
    TextBox, Ui,
    markdown::{self, Block},
    selection_rects, setting,
};
use crate::app::gui::find::{Matches, colors};
use bro_core::sessions::conversation::{Conversation, Item, NoteKind, Step, StepKind};
use bro_gfx::Point;
use regex::Regex;
use std::{borrow::Cow, collections::HashMap, ops::Range, sync::Arc};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Part {
    #[default]
    Message,
    Markdown(usize, Piece),
    Step(usize),
    Note,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Piece {
    Text,
    Code(usize),
    Cell(usize, usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LocalMatch {
    part: Part,
    bytes: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Hit {
    pub item: usize,
    local: LocalMatch,
}

struct Entry {
    item: Arc<Item>,
    parts: Vec<(Part, String)>,
    hits: Option<Vec<LocalMatch>>,
}

#[derive(Default)]
pub(crate) struct Search {
    snapshot: Option<Arc<Conversation>>,
    cache: HashMap<usize, Entry>,
    pub(crate) matches: Matches<Hit>,
}

impl Search {
    pub(crate) fn clear_matches(&mut self) {
        self.snapshot = None;
        self.matches = Matches::default();
        for entry in self.cache.values_mut() {
            entry.hits = None;
        }
    }

    pub(super) fn update(
        &mut self,
        conversation: Option<&Arc<Conversation>>,
        matcher: Option<&Regex>,
    ) {
        let (Some(conversation), Some(matcher)) = (conversation, matcher) else {
            if self.snapshot.is_some() {
                self.clear_matches();
            }
            return;
        };
        if self
            .snapshot
            .as_ref()
            .is_none_or(|old| !Arc::ptr_eq(old, conversation))
        {
            let chosen = self
                .matches
                .selected
                .and_then(|i| self.matches.hits.get(i))
                .and_then(|hit| {
                    let item = self.snapshot.as_ref()?.items.get(hit.item)?.clone();
                    Some((item, hit.local.clone()))
                });
            let mut old = std::mem::take(&mut self.cache);
            self.matches.hits.clear();
            self.matches.selected = None;
            for (index, item) in conversation.items.iter().enumerate() {
                let key = Arc::as_ptr(item) as usize;
                let entry = self.cache.entry(key).or_insert_with(|| {
                    old.remove(&key)
                        .filter(|entry| Arc::ptr_eq(&entry.item, item))
                        .unwrap_or_else(|| Entry {
                            item: item.clone(),
                            parts: parts(item),
                            hits: None,
                        })
                });
                let hits = entry.hits.get_or_insert_with(|| {
                    entry
                        .parts
                        .iter()
                        .flat_map(|(part, text)| {
                            matcher.find_iter(text).map(|m| LocalMatch {
                                part: *part,
                                bytes: m.range(),
                            })
                        })
                        .collect()
                });
                if let Some((old, local)) = &chosen
                    && Arc::ptr_eq(old, item)
                {
                    self.matches.selected = hits
                        .iter()
                        .position(|h| h == local)
                        .map(|pos| self.matches.hits.len() + pos);
                }
                self.matches
                    .hits
                    .extend(hits.iter().cloned().map(|local| Hit { item: index, local }));
            }
            if self.matches.selected.is_none() {
                self.matches.select_last();
            }
            self.snapshot = Some(conversation.clone());
        }
        self.matches.apply_navigation();
    }

    pub(super) fn current(&self) -> Option<&Hit> {
        self.matches.hits.get(self.matches.selected?)
    }
}

fn parts(item: &Item) -> Vec<(Part, String)> {
    match item {
        Item::You { text, command, .. } => vec![(
            Part::Message,
            command
                .then(|| setting(text))
                .flatten()
                .unwrap_or_else(|| crate::quips::collapse_with_expansions(text).0),
        )],
        Item::Said { text, .. } => {
            let mut out = Vec::new();
            for (i, block) in markdown::parse(text).into_iter().enumerate() {
                let part = |piece| Part::Markdown(i, piece);
                match block {
                    Block::Para(spans)
                    | Block::Heading(_, spans)
                    | Block::Quote(spans)
                    | Block::Callout { spans, .. }
                    | Block::Item { spans, .. } => {
                        out.push((part(Piece::Text), markdown::plain(&spans)));
                    }
                    Block::Code { lines, .. } => out.extend(
                        lines
                            .into_iter()
                            .enumerate()
                            .map(|(n, line)| (part(Piece::Code(n)), line)),
                    ),
                    Block::Table { rows, .. } => {
                        for (row, cells) in rows.iter().enumerate() {
                            out.extend(cells.iter().enumerate().map(|(col, cell)| {
                                (part(Piece::Cell(row, col)), markdown::plain(cell))
                            }));
                        }
                    }
                    Block::Rule => {}
                }
            }
            out
        }
        Item::Did { steps } => steps
            .iter()
            .enumerate()
            .map(|(i, step)| {
                let mut text = step.label.clone();
                if let Some(detail) = step_detail(step) {
                    text.push_str("   ");
                    text.push_str(detail);
                }
                (Part::Step(i), text)
            })
            .collect(),
        Item::Note { kind, text, .. } => note_text(*kind, text)
            .map(|s| (Part::Note, s.into_owned()))
            .into_iter()
            .collect(),
    }
}

pub(super) fn step_detail(step: &Step) -> Option<&str> {
    (step.kind != StepKind::Mcp)
        .then_some(step.detail.as_deref())
        .flatten()?
        .lines()
        .next()
        .filter(|detail| !detail.is_empty() && !step.label.contains(detail))
}

pub(super) fn note_text(kind: NoteKind, text: &str) -> Option<Cow<'_, str>> {
    match kind {
        NoteKind::Interrupted => Some("Stopped".into()),
        NoteKind::Compacted => Some("Earlier conversation summarised".into()),
        NoteKind::Error => Some(
            if text.is_empty() {
                "The turn stopped on an error"
            } else {
                text
            }
            .into(),
        ),
        NoteKind::Worked
            if text.contains('m')
                || text.contains('h')
                || text
                    .trim_end_matches('s')
                    .parse::<u32>()
                    .is_ok_and(|s| s >= 20) =>
        {
            Some(format!("Worked {text}").into())
        }
        NoteKind::Worked | NoteKind::Subagent => None,
    }
}

#[derive(Default)]
pub(super) struct Paint<'a> {
    pub search: Option<&'a Search>,
    pub item: usize,
    pub viewport: Option<bro_gfx::Rect>,
    pub target_y: Option<f32>,
}

impl Paint<'_> {
    pub fn current(&self) -> Option<Part> {
        self.search?
            .current()
            .filter(|hit| hit.item == self.item)
            .map(|hit| hit.local.part)
    }

    pub fn current_bytes(&self, part: Part) -> Option<&Range<usize>> {
        let hit = self.search?.current()?;
        (hit.item == self.item && hit.local.part == part).then_some(&hit.local.bytes)
    }

    pub fn text(&mut self, ui: &mut Ui, part: Part, b: &TextBox, at: Point, base: usize) {
        let Some(search) = self.search else { return };
        let hits = &search.matches.hits;
        let key = (self.item, part);
        let lines = &b.layout.lines;
        let visible = self.viewport.and_then(|viewport| {
            let top = (viewport.y - at.y) * ui.scale;
            let bottom = (viewport.bottom() - at.y) * ui.scale;
            let first = lines.partition_point(|line| line.top + line.height < top);
            let end = lines.partition_point(|line| line.top <= bottom);
            (first < end).then(|| lines[first].text.start..lines[end - 1].text.end)
        });
        // The match being revealed can still be outside the viewport on this frame.
        if self.target_y.is_none() && let Some(bytes) = self.current_bytes(part) {
            let range = (base + bytes.start)..(base + bytes.end);
            self.target_y = selection_rects(&b.layout, at, ui.scale, &range, false).first().map(|r| r.y);
        }
        let Some(visible) = visible else { return };
        let start = hits.partition_point(|hit| {
            let hit_key = (hit.item, hit.local.part);
            hit_key < key || (hit_key == key && hit.local.bytes.end + base <= visible.start)
        });
        for (index, hit) in hits
            .iter()
            .enumerate()
            .skip(start)
            .take_while(|(_, hit)| (hit.item, hit.local.part) == key && hit.local.bytes.start + base < visible.end)
        {
            let range = (base + hit.local.bytes.start)..(base + hit.local.bytes.end);
            let active = Some(index) == search.matches.selected;
            for rect in selection_rects(&b.layout, at, ui.scale, &range, false) {
                ui.round(rect, 2.0, colors(ui, active));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_rendered_markdown_and_all_retained_items() {
        let mut conversation = Conversation::subagent(bro_core::Harness::Codex);
        conversation.items = (0..400)
            .map(|i| {
                Arc::new(Item::Said {
                    text: if i == 0 {
                        "## Café **needle**\n\n```text\nold needle\n```".into()
                    } else {
                        format!("message {i}")
                    },
                    at_ms: None,
                })
            })
            .collect();
        let conversation = Arc::new(conversation);
        let mut search = Search::default();
        let regex = crate::app::gui::find::literal("NEEDLE").unwrap();
        search.update(Some(&conversation), Some(&regex));
        assert_eq!(search.matches.hits.len(), 2);
        assert_eq!(search.current().unwrap().item, 0);
        assert!(matches!(
            search.current().unwrap().local.part,
            Part::Markdown(_, Piece::Code(0))
        ));
        search.matches.navigate(1);
        search.update(Some(&conversation), Some(&regex));
        assert!(matches!(
            search.current().unwrap().local.part,
            Part::Markdown(0, Piece::Text)
        ));
    }
}
