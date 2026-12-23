//! Desktop reply tables. Each cell has its own wrapped text, link targets and search ranges.

use super::{Align, Color, FindPart, FindPiece, Paint, Point, Span, Typo, Ui, markdown, text_block, weight};
use markdown::Alignment;
use unicode_width::UnicodeWidthStr;

/// Reserve enough room for ordinary words, then divide the remaining space between
/// columns according to how much text they have left. A long URL can ask for at
/// most a pane's width. Short columns, such as counts, keep their natural width.
fn widths(rows: &[Vec<Vec<Span>>], w: f32, gap: f32, adv: f32) -> Option<Vec<f32>> {
    let count = rows.iter().map(Vec::len).max().unwrap_or(0);
    let room = w - gap * count.saturating_sub(1) as f32;
    let mut want = vec![1; count];
    let mut word = vec![1; count];
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            let text = markdown::plain(cell);
            for line in text.lines() {
                want[i] = want[i].max(line.width());
                for token in line.split_whitespace() {
                    word[i] = word[i].max(token.width());
                }
            }
        }
    }
    // Leave a pixel for rounding at fractional display scales.
    let px = |n: usize| (n as f32 * adv).ceil() + 1.0;
    let preferred: Vec<_> = want.iter().map(|&n| px(n).min(w)).collect();
    if preferred.iter().sum::<f32>() <= room {
        return Some(preferred);
    }
    let mut widths: Vec<_> = want.iter().zip(word).map(|(&n, word)| px(n.min(word.clamp(8, 16)))).collect();
    let mut minimum = widths.iter().sum::<f32>();
    if minimum > room {
        // A narrow pane can still show a grid if we allow long words to wrap.
        for width in &mut widths {
            *width = width.min(px(6));
        }
        minimum = widths.iter().sum();
        if minimum > room {
            return None;
        }
    }
    let fraction = (room - minimum) / (preferred.iter().sum::<f32>() - minimum);
    for (width, target) in widths.iter_mut().zip(preferred) {
        *width += (target - *width) * fraction;
    }
    Some(widths)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    ui: &mut Ui, c: &Typo, rows: &[Vec<Vec<Span>>], header: bool, alignment: &[Alignment],
    at: Point, w: f32, ink: Color, block: usize, p: &mut Paint,
) -> f32 {
    let gap = c.adv * 2.0;
    let pad = (c.lh * 0.22).round();
    let columns = widths(rows, w, gap, c.adv);
    let rule = columns.as_ref().map_or(w, |cols| cols.iter().sum::<f32>() + gap * cols.len().saturating_sub(1) as f32);
    let labels = columns.is_none() && header && rows.len() > 1;
    let mut y = at.y;
    for (ri, row) in rows.iter().enumerate().skip(usize::from(labels)) {
        let head = header && ri == 0;
        let mut x = at.x;
        let mut bottom = y;
        for (i, cell) in row.iter().enumerate() {
            let (width, align) = if let Some(cols) = &columns {
                if i > 0 {
                    p.text.gap = "\t";
                }
                let align = match alignment.get(i) {
                    Some(Alignment::Center) => Align::Center,
                    Some(Alignment::Right) => Align::Right,
                    _ => Align::Left,
                };
                (cols[i], align)
            } else {
                // When even short words can't fit side by side, keep the heading with its value.
                if i > 0 {
                    y = bottom + pad;
                }
                if labels && let Some(label) = rows[0].get(i).filter(|l| !l.is_empty()) {
                    p.text.part = FindPart::Markdown(block, FindPiece::Cell(0, i));
                    y += text_block(ui, c, label, Point::new(x, y), w, c.body, ink, weight::BOLD, Some(Align::Left), p);
                }
                (w, Align::Left)
            };
            p.text.part = FindPart::Markdown(block, FindPiece::Cell(ri, i));
            let weight = if head { weight::BOLD } else { weight::REGULAR };
            let h = text_block(ui, c, cell, Point::new(x, y), width, c.body, ink, weight, Some(align), p);
            bottom = bottom.max(y + h);
            if columns.is_some() {
                x += width + gap;
            }
        }
        y = bottom;
        if ri + 1 < rows.len() || head {
            if p.draw {
                ui.hline(at.x, y + pad, rule, if head { c.muted.with_alpha(0.65) } else { ui.t.hairline });
            }
            y += 2.0 * pad;
        }
    }
    y - at.y
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Action, Conversation, Item, LINK, Pos, Search, keep_text, pos_at, said, selected_text};
    use crate::file_view::gui::tests::with_ui;
    use std::sync::Arc;

    #[test]
    fn long_outcomes_wrap_in_their_own_column_and_keep_links_search_and_copy() {
        let source = "| Strategy | Reported outcome |\n\
                      | --- | --- |\n\
                      | Helping solve condo financing problems | A listing agent researched four previous sales in the building and saved a deal that closed two weeks later. [Read the story](https://example.org/story) |\n\
                      | Open houses | Five visits. |";
        let blocks = markdown::parse(source);
        let mut conversation = Conversation::subagent(bro_core::Harness::Codex);
        conversation.items.push(Arc::new(Item::Said { text: source.into(), at_ms: None }));
        let mut search = Search::default();
        search.update(Some(&Arc::new(conversation)), Some(&regex::Regex::new("Read the story").unwrap()));

        for (width, scale) in [(860.0, 1.5), (340.0, 1.0)] {
            with_ui("graphite", 960.0, 1800.0, |ui| {
                ui.scale = scale;
                let c = Typo::new(ui, if width > 600.0 { 19.0 } else { 14.0 });
                let origin = Point::new(12.0, 10.0);
                let mut p = Paint::measuring(1);
                let measured = said(ui, &c, &blocks, origin, width, c.text, false, &mut p);
                p.draw = true;
                p.text.collect = true;
                p.find.search = Some(&search);
                p.find.viewport = Some(ui.screen);
                let height = said(ui, &c, &blocks, origin, width, c.text, false, &mut p);
                assert_eq!(height, measured);
                let runs = &p.text.runs;
                assert_eq!(runs.len(), 6);
                for pair in runs.chunks_exact(2) {
                    assert_eq!(pair[0].at.x, origin.x);
                    assert_eq!(pair[1].at.x, runs[1].at.x);
                    assert_eq!(pair[0].at.y, pair[1].at.y);
                    assert!(pair[0].rect().right() < pair[1].at.x);
                    assert!(pair[1].rect().right() <= origin.x + width + 0.01);
                }
                assert!(runs[3].layout.lines.len() > 1);
                assert!(runs[4].at.y > runs[2].rect().bottom().max(runs[3].rect().bottom()));
                assert_eq!(p.links, ["https://example.org/story"]);
                let link = ui.hits.iter().find(|h| matches!(h.action, Action::Focus(1, LINK))).unwrap().rect;
                assert!(link.x >= runs[1].at.x && link.bottom() <= runs[4].at.y);
                assert_eq!(pos_at(runs, link.center()).unwrap().key, (0, 3));
                assert!((p.find.target_y.unwrap() - link.y).abs() < 0.01);
                let mut kept = Default::default();
                keep_text(&mut kept, runs);
                let all = (Pos { key: (0, 0), byte: 0 }, Pos { key: (0, 5), byte: 12 });
                let copied = selected_text(all, &kept, &|_| None);
                assert!(copied.starts_with("Strategy\tReported outcome\nHelping solve condo financing problems\tA listing agent"));
                assert!(copied.ends_with("two weeks later. Read the story\nOpen houses\tFive visits."));
            });
        }
    }

    #[test]
    fn short_cells_align_by_column_and_a_tiny_pane_keeps_each_heading_with_its_value() {
        let blocks = markdown::parse("| Quantity | Region | Description |\n| ---: | :---: | --- |\n| 2 | US | First<br>second |\n| 12 | UK | Next |");
        with_ui("graphite", 800.0, 800.0, |ui| {
            let c = Typo::new(ui, 16.0);
            let mut render = |width| {
                let mut p = Paint::measuring(1);
                p.draw = true;
                p.text.collect = true;
                said(ui, &c, &blocks, Point::new(0.0, 0.0), width, c.text, false, &mut p);
                p.text.runs
            };
            let grid = render(680.0);
            assert_eq!(grid[5].layout.lines.len(), 2);
            assert!(grid[6].at.y > grid[5].rect().bottom());
            let last = grid[3].layout.glyphs.last().unwrap();
            assert!((last.x + last.w - grid[3].w).abs() < 1.0);
            let first = &grid[4].layout.glyphs[0];
            assert!((first.x * 2.0 + grid[4].layout.lines[0].width - grid[4].w).abs() < 1.0);
            assert_eq!(pos_at(&grid, Point::new(last.x + 1.0, grid[3].at.y + 5.0)).unwrap().key, grid[3].key);
            let stacked = render(150.0);
            let text: Vec<_> = stacked.iter().map(|r| r.layout.text.as_str()).collect();
            assert_eq!(text, ["Quantity", "2", "Region", "US", "Description", "First\nsecond", "Quantity", "12", "Region", "UK", "Description", "Next"]);
            assert!(stacked.windows(2).all(|pair| pair[0].rect().bottom() <= pair[1].at.y));
        });
    }
}
