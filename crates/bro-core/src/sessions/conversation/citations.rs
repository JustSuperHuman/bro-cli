use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use regex::Regex;
use std::sync::LazyLock;

/// Convert Codex directives only where Markdown treats them as prose.
pub(super) fn links(text: String) -> String {
    if !text.contains(":codex-file-citation{") {
        return text;
    }
    static CITATION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#":codex-file-citation\{[ \t]*(?:[\w-]+="[^"\r\n]*"[ \t]+)*?path="([^"<>\r\n]+)"(?:[ \t]+[\w-]+="[^"\r\n]*")*[ \t]*\}"#).unwrap()
    });
    let mut protected = 0;
    let mut prose = Parser::new(&text)
        .into_offset_iter()
        .filter_map(|(event, range)| {
            match event {
                Event::Start(Tag::CodeBlock(_) | Tag::Link { .. } | Tag::Image { .. }) => {
                    protected += 1
                }
                Event::End(TagEnd::CodeBlock | TagEnd::Link | TagEnd::Image) => protected -= 1,
                Event::Text(_) if protected == 0 => return Some(range),
                _ => {}
            }
            None
        })
        .peekable();
    let mut out = String::new();
    let mut last = 0;
    for caps in CITATION.captures_iter(&text) {
        let whole = caps.get(0).unwrap();
        while prose.peek().is_some_and(|r| r.end <= whole.start()) {
            prose.next();
        }
        if !prose.peek().is_some_and(|r| r.contains(&whole.start())) {
            continue;
        }
        let path = caps[1].replace('\\', "/");
        let name = path.rsplit('/').next().unwrap();
        if name.is_empty() || path.chars().any(char::is_control) {
            continue;
        }
        out.push_str(&text[last..whole.start()]);
        out.push('[');
        for c in name.chars() {
            if matches!(c, '[' | ']' | '*' | '_' | '`' | '~' | '&') {
                out.push('\\');
            }
            out.push(c);
        }
        out.push_str("](<");
        out.push_str(&path.replace('&', "&amp;"));
        out.push_str(">)");
        last = whole.end();
    }
    out.push_str(&text[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_file_citations() {
        let a = r#":codex-file-citation{path="K:/@MARKETING/pdf/PrizePilot-Flyer-Letter-Ink-Saver.pdf" purpose="output"}"#;
        let b = r#":codex-file-citation{purpose="output" path="K:\My Files\Full Color (2).pdf"}"#;
        assert_eq!(
            links(format!("{a}\n\nSee {b}.")),
            "[PrizePilot-Flyer-Letter-Ink-Saver.pdf](<K:/@MARKETING/pdf/PrizePilot-Flyer-Letter-Ink-Saver.pdf>)\n\nSee [Full Color (2).pdf](<K:/My Files/Full Color (2).pdf>)."
        );
        let literal = format!("`{a}`\n\n~~~\n{a}\n~~~\n\n:codex-file-citation{{path=\"unfinished");
        assert_eq!(links(literal.clone()), literal);
    }
}
