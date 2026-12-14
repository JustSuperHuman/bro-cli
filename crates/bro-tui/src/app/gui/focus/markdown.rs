//! Adapts CommonMark and the GitHub extensions into the native Focus View blocks.

pub use pulldown_cmark::{Alignment, BlockQuoteKind};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Heading(u8, Vec<Span>),
    Para(Vec<Span>),
    Item { depth: usize, mark: Mark, spans: Vec<Span> },
    Quote(Vec<Span>),
    Callout { kind: BlockQuoteKind, spans: Vec<Span> },
    Code { lang: String, lines: Vec<String> },
    Rule,
    Table { rows: Vec<Vec<Vec<Span>>>, header: bool, alignment: Vec<Alignment> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    Bullet,
    Number(String),
    Check(bool),
    Continuation,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub strike: bool,
    pub link: Option<String>,
}

pub fn plain(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

fn options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES | Options::ENABLE_GFM
}

/// Explicit destinations can also be local paths. HTML and other URI schemes
/// are never interpreted by the native renderer.
fn destination(href: &str) -> Option<String> {
    if href.is_empty() || href.starts_with('#') || href.chars().any(char::is_control) {
        return None;
    }
    if let Some((scheme, rest)) = href.split_once(':')
        && scheme.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))
        && !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https" | "mailto" | "file")
        && !(scheme.len() == 1 && rest.starts_with(['/', '\\']))
    {
        // Bro's path links also use a numeric suffix for line numbers.
        if rest.is_empty() || !rest.bytes().all(|c| c.is_ascii_digit() || c == b':') {
            return None;
        }
    }
    Some(href.to_owned())
}

fn url_end(text: &str) -> usize {
    let mut end = text.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\x60')).unwrap_or(text.len());
    while end > 0 && text[..end].ends_with(['.', ',', ';', ':', '!', '?', ')', '\'']) {
        if text[..end].ends_with(')') && text[..end].matches('(').count() >= text[..end].matches(')').count() {
            break;
        }
        end -= 1;
    }
    end
}

#[derive(Default)]
struct Inline {
    spans: Vec<Span>,
    bold: usize,
    italic: usize,
    strike: usize,
    links: Vec<Option<String>>,
}

impl Inline {
    fn push(&mut self, text: &str, code: bool, link: Option<String>) {
        if text.is_empty() {
            return;
        }
        let span = Span { text: text.to_owned(), code, link, bold: self.bold > 0, italic: self.italic > 0, strike: self.strike > 0 };
        if let Some(last) = self.spans.last_mut()
            && last.bold == span.bold && last.italic == span.italic && last.strike == span.strike && last.code == span.code && last.link == span.link
        {
            last.text.push_str(text);
        } else {
            self.spans.push(span);
        }
    }

    fn text(&mut self, text: &str) {
        if let Some(link) = self.links.last() {
            self.push(text, false, link.clone());
            return;
        }
        let mut at = 0;
        for (start, _) in text.match_indices("http") {
            if start < at || text[..start].ends_with(char::is_alphanumeric) {
                continue;
            }
            let tail = &text[start..];
            if !(tail.starts_with("https://") || tail.starts_with("http://")) {
                continue;
            }
            let end = start + url_end(tail);
            if end <= start + 8 {
                continue;
            }
            self.push(&text[at..start], false, None);
            let url = &text[start..end];
            self.push(url, false, Some(url.to_owned()));
            at = end;
        }
        self.push(&text[at..], false, None);
    }

    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(Tag::Strong) => self.bold += 1,
            Event::End(TagEnd::Strong) => self.bold -= 1,
            Event::Start(Tag::Emphasis) => self.italic += 1,
            Event::End(TagEnd::Emphasis) => self.italic -= 1,
            Event::Start(Tag::Strikethrough) => self.strike += 1,
            Event::End(TagEnd::Strikethrough) => self.strike -= 1,
            Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => self.links.push(destination(&dest_url)),
            Event::End(TagEnd::Link | TagEnd::Image) => { self.links.pop(); }
            Event::Text(text) => self.text(&text),
            Event::Code(text) => self.push(&text, true, self.links.last().cloned().flatten()),
            Event::InlineHtml(html) if matches!(html.to_ascii_lowercase().as_str(), "<br>" | "<br/>" | "<br />") => self.push("\n", false, None),
            Event::Html(html) | Event::InlineHtml(html) => self.push(&html, false, None),
            Event::SoftBreak => self.push(" ", false, self.links.last().cloned().flatten()),
            Event::HardBreak => self.push("\n", false, self.links.last().cloned().flatten()),
            Event::FootnoteReference(name) => self.push(&format!("[{name}]"), false, None),
            _ => {}
        }
    }
}

struct ListItem {
    depth: usize,
    mark: Mark,
    started: bool,
}

#[derive(Default)]
struct Table {
    rows: Vec<Vec<Vec<Span>>>,
    row: Vec<Vec<Span>>,
    alignment: Vec<Alignment>,
    header: bool,
}

#[derive(Default)]
struct Document {
    blocks: Vec<Block>,
    inline: Inline,
    heading: Option<u8>,
    quotes: Vec<Option<BlockQuoteKind>>,
    lists: Vec<Option<u64>>,
    items: Vec<ListItem>,
    code: Option<(String, String)>,
    table: Option<Table>,
}

impl Document {
    fn flush(&mut self) {
        let spans = std::mem::take(&mut self.inline.spans);
        if spans.is_empty() {
            return;
        }
        let block = if let Some(level) = self.heading {
            Block::Heading(level, spans)
        } else if let Some(item) = self.items.last_mut() {
            let mark = if item.started { Mark::Continuation } else { item.mark.clone() };
            item.started = true;
            Block::Item { depth: item.depth, mark, spans }
        } else {
            match self.quotes.last_mut() {
                Some(kind) => match kind.take() {
                    Some(kind) => Block::Callout { kind, spans },
                    None => Block::Quote(spans),
                },
                None => Block::Para(spans),
            }
        };
        self.blocks.push(block);
    }

    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                self.flush();
                self.heading = Some(level as u8);
            }
            Event::End(TagEnd::Heading(_)) => { self.flush(); self.heading = None; }
            Event::End(TagEnd::Paragraph | TagEnd::HtmlBlock) => self.flush(),
            Event::Start(Tag::BlockQuote(kind)) => { self.flush(); self.quotes.push(kind); }
            Event::End(TagEnd::BlockQuote(_)) => { self.flush(); self.quotes.pop(); }
            Event::Start(Tag::List(number)) => { self.flush(); self.lists.push(number); }
            Event::End(TagEnd::List(_)) => { self.flush(); self.lists.pop(); }
            Event::Start(Tag::Item) => {
                let mark = self.lists.last_mut().and_then(Option::as_mut).map_or(Mark::Bullet, |number| {
                    let mark = Mark::Number(number.to_string());
                    *number = number.saturating_add(1);
                    mark
                });
                self.items.push(ListItem { depth: self.lists.len().saturating_sub(1), mark, started: false });
            }
            Event::End(TagEnd::Item) => { self.flush(); self.items.pop(); }
            Event::TaskListMarker(checked) => {
                if let Some(item) = self.items.last_mut() {
                    item.mark = Mark::Check(checked);
                }
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                self.flush();
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => info.split_whitespace().next().unwrap_or("").to_owned(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((lang, String::new()));
            }
            Event::Text(text) if self.code.is_some() => {
                if let Some((_, body)) = &mut self.code {
                    body.push_str(&text);
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((lang, text)) = self.code.take() {
                    self.blocks.push(Block::Code { lang, lines: text.lines().map(str::to_owned).collect() });
                }
            }
            Event::Rule => { self.flush(); self.blocks.push(Block::Rule); }
            Event::Start(Tag::Table(alignment)) => {
                self.flush();
                self.table = Some(Table { alignment, ..Table::default() });
            }
            Event::End(TagEnd::TableCell) => {
                if let Some(table) = &mut self.table {
                    table.row.push(std::mem::take(&mut self.inline.spans));
                }
            }
            Event::End(end @ (TagEnd::TableHead | TagEnd::TableRow)) => {
                if let Some(table) = &mut self.table {
                    table.header |= end == TagEnd::TableHead;
                    table.rows.push(std::mem::take(&mut table.row));
                }
            }
            Event::End(TagEnd::Table) => {
                if let Some(table) = self.table.take() {
                    self.blocks.push(Block::Table { rows: table.rows, header: table.header, alignment: table.alignment });
                }
            }
            Event::Start(Tag::FootnoteDefinition(name)) => {
                self.flush();
                self.inline.push(&format!("[{name}] "), false, None);
            }
            Event::End(TagEnd::FootnoteDefinition) => self.flush(),
            event => self.inline.event(event),
        }
    }
}

pub fn parse(text: &str) -> Vec<Block> {
    let mut doc = Document::default();
    for event in Parser::new_ext(text, options()) {
        doc.event(event);
    }
    doc.flush();
    doc.blocks
}

#[cfg(test)]
pub fn inline(text: &str) -> Vec<Span> {
    let mut inline = Inline::default();
    for event in Parser::new_ext(text, options()) {
        inline.event(event);
    }
    inline.spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(spans: &[Span]) -> Vec<(&str, bool, bool, bool)> {
        spans.iter().map(|s| (s.text.as_str(), s.bold, s.italic, s.code)).collect()
    }

    #[test]
    fn blocks() {
        let md = "# What changed\n\nThe daemon owns the work,\nand the apps are views.\n\n- one\n- two\n  carried on\n  - nested\n1. first\n\n```rust\nfn a() {}\n```\n> a quote\n---\n| a | b |\n|---|:-:|\n| 1 | 2 |\n- [x] done";
        let b = parse(md);
        assert!(matches!(&b[0], Block::Heading(1, s) if plain(s) == "What changed"));
        assert!(matches!(&b[1], Block::Para(s) if plain(s) == "The daemon owns the work, and the apps are views."));
        assert!(matches!(&b[2], Block::Item { depth: 0, mark: Mark::Bullet, spans } if plain(spans) == "one"));
        assert!(matches!(&b[3], Block::Item { depth: 0, spans, .. } if plain(spans) == "two carried on"));
        assert!(matches!(&b[4], Block::Item { depth: 1, spans, .. } if plain(spans) == "nested"));
        assert!(matches!(&b[5], Block::Item { mark: Mark::Number(n), .. } if n == "1"));
        assert!(matches!(&b[6], Block::Code { lang, lines } if lang == "rust" && lines == &["fn a() {}".to_string()]));
        assert!(matches!(&b[7], Block::Quote(s) if plain(s) == "a quote"));
        assert_eq!(b[8], Block::Rule);
        assert!(matches!(&b[9], Block::Table { rows, header: true, .. } if rows.len() == 2 && plain(&rows[1][1]) == "2"));
        assert!(matches!(&b[10], Block::Item { mark: Mark::Check(true), spans, .. } if plain(spans) == "done"));
    }

    #[test]
    fn inline_marks() {
        assert_eq!(texts(&inline("a **bold** and *it* `code` end")), [("a ", false, false, false), ("bold", true, false, false), (" and ", false, false, false), ("it", false, true, false), (" ", false, false, false), ("code", false, false, true), (" end", false, false, false)]);
        assert_eq!(plain(&inline("snake_case_name stays")), "snake_case_name stays");
        assert_eq!(plain(&inline("2 * 3 = 6 and a ** b")), "2 * 3 = 6 and a ** b", "unclosed marks are literal");
        let l = inline("see [the docs](https://docs.rs/x) or https://example.com/a.");
        assert_eq!(l[1].link.as_deref(), Some("https://docs.rs/x"));
        assert_eq!(l[1].text, "the docs");
        assert_eq!(l[3].text, "https://example.com/a");
        assert_eq!(l[4].text, ".", "the full stop isn't part of the address");
        assert_eq!(plain(&inline("\\*not italic\\*")), "*not italic*");
    }

    #[test]
    fn rich_agent_reply() {
        let source = concat!(
            "Report\n======\n\n***Strong emphasis*** and [the report][report].  \nNext line.\n\n",
            "> [!TIP]\n> Check the output first.\n\n7. One\n8. Two\n\n",
            "| Name | Result |\n| :--- | ---: |\n| a\\|b | 3 |\n\n",
            "````ts\n  ```  \n````\n\n[report]: <docs/my report.md#L12>\n\n",
            "<button onclick=\"alert(1)\">literal markup</button>"
        );
        let reply = parse(source);
        assert_eq!(reply.len(), 8, "{reply:#?}");
        assert!(matches!(&reply[0], Block::Heading(1, title) if plain(title) == "Report"));
        let Block::Para(spans) = &reply[1] else { panic!("expected a paragraph") };
        assert!(spans[0].bold && spans[0].italic);
        assert!(spans.iter().any(|s| s.text == "the report" && s.link.as_deref() == Some("docs/my report.md#L12")));
        assert!(plain(spans).contains("\nNext line."));
        assert!(matches!(&reply[2], Block::Callout { kind: BlockQuoteKind::Tip, spans } if plain(spans) == "Check the output first."));
        assert!(matches!(&reply[3], Block::Item { mark: Mark::Number(n), .. } if n == "7"));
        assert!(matches!(&reply[4], Block::Item { mark: Mark::Number(n), .. } if n == "8"));
        assert!(matches!(&reply[5], Block::Table { alignment, rows, .. } if alignment == &[Alignment::Left, Alignment::Right] && plain(&rows[1][0]) == "a|b"));
        assert!(matches!(&reply[6], Block::Code { lang, lines } if lang == "ts" && lines == &["  ```  "]));
        assert!(matches!(&reply[7], Block::Para(spans) if plain(spans).contains("<button")));
        assert!(inline("[unsafe](javascript:alert%281%29)").iter().all(|span| span.link.is_none()));
    }
}
