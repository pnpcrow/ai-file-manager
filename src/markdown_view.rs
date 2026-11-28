//! Quick Look for Markdown.
//!
//! The preview shows the text a reader would see. Markers such as `#` and
//! `**` stay in the source and are not part of the rendered line. The subset
//! is headings, paragraphs, emphasis, inline code, fenced code, lists, quotes,
//! and a horizontal rule. That is the preview Windows does not draw itself;
//! the raw file is still what an editor saves.

use eframe::egui;

/// One block in reading order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Heading { level: u8, text: String },
    Paragraph(String),
    Code { text: String },
    List { ordered: bool, items: Vec<String> },
    Quote(String),
    Rule,
}

/// Parsed markdown. [`visible_lines`] is what the preview draws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub blocks: Vec<Block>,
}

/// Parse `source`. The result is empty only when `source` has no blocks.
pub fn parse(source: &str) -> Document {
    let mut blocks = Vec::new();
    let lines: Vec<&str> = source.split('\n').collect();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index].trim_end_matches('\r');
        if line.trim().is_empty() {
            index += 1;
            continue;
        }
        if line.trim() == "---" || line.trim() == "***" {
            blocks.push(Block::Rule);
            index += 1;
            continue;
        }
        if let Some(rest) = line.strip_prefix("```") {
            let mut body = String::new();
            index += 1;
            while index < lines.len() && !lines[index].trim_end_matches('\r').starts_with("```") {
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str(lines[index].trim_end_matches('\r'));
                index += 1;
            }
            if index < lines.len() {
                index += 1;
            }
            let _lang = rest.trim();
            blocks.push(Block::Code { text: body });
            continue;
        }
        if let Some(level) = heading_level(line) {
            blocks.push(Block::Heading {
                level,
                text: inline(line.trim_start_matches('#').trim()),
            });
            index += 1;
            continue;
        }
        if let Some(text) = line.trim().strip_prefix("> ") {
            blocks.push(Block::Quote(inline(text)));
            index += 1;
            continue;
        }
        if line.trim() == ">" {
            blocks.push(Block::Quote(String::new()));
            index += 1;
            continue;
        }
        if list_marker(line).is_some() {
            let ordered = list_marker(line).unwrap().0;
            let mut items = Vec::new();
            while index < lines.len() {
                let current = lines[index].trim_end_matches('\r');
                let Some((_, item)) = list_marker(current) else {
                    break;
                };
                items.push(inline(item));
                index += 1;
            }
            blocks.push(Block::List { ordered, items });
            continue;
        }
        let mut paragraph = String::new();
        while index < lines.len() {
            let current = lines[index].trim_end_matches('\r');
            if current.trim().is_empty()
                || heading_level(current).is_some()
                || current.trim().starts_with("```")
                || list_marker(current).is_some()
                || current.trim().starts_with("> ")
                || current.trim() == "---"
            {
                break;
            }
            if !paragraph.is_empty() {
                paragraph.push(' ');
            }
            paragraph.push_str(current.trim());
            index += 1;
        }
        if !paragraph.is_empty() {
            blocks.push(Block::Paragraph(inline(&paragraph)));
        }
    }
    Document { blocks }
}

/// Lines the preview shows, without markdown markers.
pub fn visible_lines(doc: &Document) -> Vec<String> {
    let mut lines = Vec::new();
    for block in &doc.blocks {
        match block {
            Block::Heading { text, .. } | Block::Paragraph(text) | Block::Quote(text) => {
                lines.push(text.clone());
            }
            Block::Code { text } => lines.push(text.clone()),
            Block::List { items, .. } => lines.extend(items.clone()),
            Block::Rule => lines.push(String::new()),
        }
    }
    lines
}

fn heading_level(line: &str) -> Option<u8> {
    let trimmed = line.trim_start();
    if !trimmed.starts_with('#') {
        return None;
    }
    let level = trimmed.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&level) && trimmed.as_bytes().get(level) == Some(&b' ') {
        Some(level as u8)
    } else {
        None
    }
}

/// `(ordered, item text)` when `line` is a list item.
fn list_marker(line: &str) -> Option<(bool, &str)> {
    let trimmed = line.trim();
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
    {
        return Some((false, rest));
    }
    let mut digits = 0;
    let bytes = trimmed.as_bytes();
    while bytes.get(digits).is_some_and(u8::is_ascii_digit) {
        digits += 1;
    }
    if digits > 0 && bytes.get(digits) == Some(&b'.') && bytes.get(digits + 1) == Some(&b' ') {
        return Some((true, &trimmed[digits + 2..]));
    }
    None
}

/// Drop emphasis, strong, and inline code markers. Link text stays, the URL does not.
fn inline(text: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '`' {
            index += 1;
            while index < chars.len() && chars[index] != '`' {
                out.push(chars[index]);
                index += 1;
            }
            if index < chars.len() {
                index += 1;
            }
            continue;
        }
        if chars[index] == '*' {
            let strong = chars.get(index + 1) == Some(&'*');
            let marker = if strong { 2 } else { 1 };
            let close = find_marker(&chars[index + marker..], if strong { "**" } else { "*" });
            if let Some(end) = close {
                let start = index + marker;
                out.push_str(&chars[start..start + end].iter().collect::<String>());
                index = start + end + marker;
                continue;
            }
        }
        if chars[index] == '[' {
            if let Some(close) = chars[index + 1..].iter().position(|c| *c == ']') {
                let text_end = index + 1 + close;
                if chars.get(text_end + 1) == Some(&'(') {
                    if let Some(url_end) = chars[text_end + 2..].iter().position(|c| *c == ')') {
                        out.push_str(&chars[index + 1..text_end].iter().collect::<String>());
                        index = text_end + 2 + url_end + 1;
                        continue;
                    }
                }
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

fn find_marker(chars: &[char], marker: &str) -> Option<usize> {
    let marker: Vec<char> = marker.chars().collect();
    chars
        .windows(marker.len())
        .position(|window| window == marker.as_slice())
}

/// Draw the document. Headings are their own labels so a screen reader hears
/// the heading text and not the `#` marks.
pub fn render(ui: &mut egui::Ui, doc: &Document) {
    for block in &doc.blocks {
        match block {
            Block::Heading { level, text } => {
                let size = 22.0 - (*level as f32 - 1.0) * 2.0;
                ui.add(
                    egui::Label::new(egui::RichText::new(text).strong().size(size))
                        .selectable(true),
                );
            }
            Block::Paragraph(text) => {
                ui.add(egui::Label::new(text.as_str()).wrap());
            }
            Block::Code { text } => {
                ui.add(
                    egui::Label::new(egui::RichText::new(text.as_str()).monospace())
                        .selectable(true),
                );
            }
            Block::List { ordered, items } => {
                for (index, item) in items.iter().enumerate() {
                    let bullet = if *ordered {
                        format!("{}. {item}", index + 1)
                    } else {
                        format!("• {item}")
                    };
                    ui.label(bullet);
                }
            }
            Block::Quote(text) => {
                ui.label(egui::RichText::new(text.as_str()).italics());
            }
            Block::Rule => {
                ui.separator();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
# Title

A **bold** word and `code`.

See [the note](https://example.test/note).

- one
- two

1. first

> quoted

```
print(1)
```
";

    #[test]
    fn the_preview_drops_markdown_markers() {
        let doc = parse(SAMPLE);
        let lines = visible_lines(&doc);
        let joined = lines.join("\n");
        assert!(joined.contains("Title"), "{joined}");
        assert!(joined.contains("bold"), "{joined}");
        assert!(joined.contains("code"), "{joined}");
        assert!(joined.contains("the note"), "{joined}");
        assert!(joined.contains("one") && joined.contains("two"), "{joined}");
        assert!(joined.contains("first"), "{joined}");
        assert!(joined.contains("quoted"), "{joined}");
        assert!(joined.contains("print(1)"), "{joined}");
        assert!(!joined.contains("# Title"), "{joined}");
        assert!(!joined.contains("**bold**"), "{joined}");
        assert!(!joined.contains("`code`"), "{joined}");
        assert!(!joined.contains("https://example.test"), "{joined}");
        assert!(doc.blocks.iter().any(|block| matches!(
            block,
            Block::Heading { level: 1, text } if text == "Title"
        )));
        assert!(doc.blocks.iter().any(|block| matches!(
            block,
            Block::List { ordered: false, items } if items == &["one".to_string(), "two".to_string()]
        )));
    }

    #[test]
    fn the_drawn_heading_is_the_title_and_not_the_marks() {
        let doc = parse(SAMPLE);
        let ctx = egui::Context::default();
        let heard = crate::ui_kit::heard(&ctx, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| render(ui, &doc));
        });
        let names: Vec<_> = heard.into_iter().map(|(_, name, _)| name).collect();
        assert!(
            names.iter().any(|name| name == "Title"),
            "heading was not drawn: {names:?}"
        );
        assert!(
            !names.iter().any(|name| name.contains("# Title")),
            "raw marks were drawn: {names:?}"
        );
    }
}
