//! Markdown rendering to styled terminal lines, with syntax highlighting.
//!
//! Parsing is done per message and cached by the transcript; completed
//! messages are never re-parsed on every streamed token. The original
//! response text stays in the transcript - this module only produces a
//! display projection.
//!
//! Model output is untrusted data: terminal control sequences are stripped
//! before anything reaches the buffer.

use crate::tui::theme::Theme;
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use std::sync::OnceLock;

/// Code blocks larger than this are shown unhighlighted to keep the UI thread
/// responsive; the content itself is still displayed and copyable.
pub const MAX_HIGHLIGHT_BYTES: usize = 100_000;

/// Remove C0/C1 control characters except newline and tab, so model output
/// cannot move the cursor, clear the screen or inject escapes.
pub fn sanitize(text: &str) -> String {
    text.chars()
        .filter(|character| {
            matches!(*character, '\n' | '\t')
                || (!character.is_control() && !('\u{80}'..='\u{9f}').contains(character))
        })
        .collect()
}

/// One fenced code block extracted for the copy controls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeBlock {
    pub language: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedMarkdown {
    pub lines: Vec<Line<'static>>,
    pub code_blocks: Vec<CodeBlock>,
    /// Line index of each code block's header row, parallel to `code_blocks`.
    /// Recorded while rendering so a frame never has to search for it.
    pub code_header_lines: Vec<usize>,
}

#[derive(Debug, Clone, Copy, Default)]
struct InlineStyle {
    bold: bool,
    italic: bool,
    code: bool,
    quote: bool,
    link: bool,
}

struct Renderer<'a> {
    theme: &'a Theme,
    width: usize,
    lines: Vec<Line<'static>>,
    current: Vec<Span<'static>>,
    current_width: usize,
    style: InlineStyle,
    quote_depth: usize,
    list_stack: Vec<Option<u64>>,
    heading: Option<u8>,
    code_block: Option<(String, String)>,
    table: Option<TableState>,
    code_blocks: Vec<CodeBlock>,
    code_header_lines: Vec<usize>,
    highlight: bool,
    link_target: Option<String>,
}

#[derive(Default)]
struct TableState {
    rows: Vec<Vec<String>>,
    row: Vec<String>,
    cell: String,
    header_rows: usize,
}

impl TableState {
    fn finish_row(&mut self) {
        if !self.row.is_empty() {
            let row = std::mem::take(&mut self.row);
            self.rows.push(row);
        }
    }

    fn width(&self, column: usize) -> usize {
        self.rows
            .iter()
            .filter_map(|row| row.get(column))
            .map(|cell| cell.chars().count())
            .max()
            .unwrap_or(0)
    }
}

impl<'a> Renderer<'a> {
    fn new(theme: &'a Theme, width: usize, highlight: bool) -> Self {
        Self {
            theme,
            width: width.max(20),
            lines: Vec::new(),
            current: Vec::new(),
            current_width: 0,
            style: InlineStyle::default(),
            quote_depth: 0,
            list_stack: Vec::new(),
            heading: None,
            code_block: None,
            table: None,
            code_blocks: Vec::new(),
            code_header_lines: Vec::new(),
            highlight,
            link_target: None,
        }
    }

    fn flush_line(&mut self) {
        let line = std::mem::take(&mut self.current);
        self.current_width = 0;
        self.lines.push(Line::from(line));
    }

    fn ensure_prefix(&mut self) {
        if !self.current.is_empty() {
            return;
        }
        let theme = self.theme;
        for _ in 0..self.quote_depth {
            self.push_span(Span::styled("│ ", Style::default().fg(theme.iris)));
        }
        if let Some(marker) = self.list_marker() {
            let indent = "  ".repeat(self.list_stack.len().saturating_sub(1));
            self.push_span(Span::raw(format!("{indent}{marker} ")));
        } else if self.quote_depth > 0 || !self.list_stack.is_empty() {
            let indent = "  ".repeat(self.list_stack.len());
            self.push_span(Span::raw(indent));
        }
        if self.heading.is_some() {
            self.push_span(Span::raw(""));
        }
    }

    fn list_marker(&self) -> Option<String> {
        match self.list_stack.last() {
            Some(Some(number)) => Some(format!("{number}.")),
            Some(None) => Some(String::from("•")),
            None => None,
        }
    }

    fn push_span(&mut self, span: Span<'static>) {
        self.current_width += span.content.chars().count();
        self.current.push(span);
    }

    fn style_for_text(&self) -> Style {
        let theme = self.theme;
        let mut style = Style::default().fg(if self.style.quote {
            theme.muted
        } else {
            theme.text
        });
        if let Some(level) = self.heading {
            style = style.fg(theme.peach).add_modifier(Modifier::BOLD);
            if level >= 3 {
                style = style.remove_modifier(Modifier::BOLD).fg(theme.assistant);
            }
        }
        if self.style.bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        if self.style.italic {
            style = style.add_modifier(Modifier::ITALIC);
        }
        if self.style.link {
            style = style.fg(theme.iris).add_modifier(Modifier::UNDERLINED);
        }
        if self.style.code {
            style = style.fg(theme.mint).bg(theme.code_bg);
        }
        style
    }

    /// Append text, wrapping at `width` on word boundaries.
    fn push_text(&mut self, text: &str) {
        self.ensure_prefix();
        let style = self.style_for_text();
        for (index, piece) in text.split('\n').enumerate() {
            if index > 0 {
                self.flush_line();
                self.ensure_prefix();
            }
            for word in split_words(piece) {
                let word_width = word.chars().count();
                if self.current_width + word_width > self.width && self.current_width > 0 {
                    self.flush_line();
                    self.ensure_prefix();
                    if word.trim().is_empty() {
                        continue;
                    }
                }
                self.push_span(Span::styled(word.to_string(), style));
            }
        }
    }

    fn start_block(&mut self) {
        if !self.current.is_empty() {
            self.flush_line();
        }
    }

    fn blank_line(&mut self) {
        self.start_block();
        if self.lines.last().map(|line| line.spans.is_empty()) != Some(true) {
            self.lines.push(Line::from(""));
        }
    }

    fn render_table(&mut self) {
        let Some(table) = self.table.take() else {
            return;
        };
        let columns = table.rows.iter().map(Vec::len).max().unwrap_or(0);
        let widths: Vec<usize> = (0..columns).map(|column| table.width(column)).collect();
        self.blank_line();
        for (index, row) in table.rows.iter().enumerate() {
            let header = index < table.header_rows.max(1);
            let mut line = String::new();
            for (column, cell) in row.iter().enumerate() {
                let width = widths[column];
                line.push_str(&format!("{:<width$}", cell, width = width));
                if column + 1 < row.len() {
                    line.push_str(" │ ");
                }
            }
            let style = if header {
                Style::default()
                    .fg(self.theme.peach)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(self.theme.text)
            };
            self.lines.push(Line::from(Span::styled(line, style)));
            if index == 0 && table.header_rows > 0 {
                let separator: String = widths
                    .iter()
                    .map(|width| "─".repeat(*width))
                    .collect::<Vec<_>>()
                    .join("─┼─");
                self.lines.push(Line::from(Span::styled(
                    separator,
                    Style::default().fg(self.theme.muted),
                )));
            }
        }
        self.blank_line();
    }

    fn handle(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start_tag(tag),
            Event::End(tag) => self.end_tag(tag),
            Event::Text(text) => {
                if let Some((_, source)) = &mut self.code_block {
                    source.push_str(&text);
                } else if self.table.is_some() {
                    if let Some(table) = &mut self.table {
                        table.cell.push_str(&text);
                    }
                } else {
                    self.push_text(&text);
                }
            }
            Event::Code(code) => {
                if self.table.is_some() {
                    if let Some(table) = &mut self.table {
                        table.cell.push_str(&code);
                    }
                } else {
                    let previous = self.style.code;
                    self.style.code = true;
                    self.push_text(&code);
                    self.style.code = previous;
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if self.table.is_some() {
                    if let Some(table) = &mut self.table {
                        table.cell.push(' ');
                    }
                } else {
                    self.flush_line();
                }
            }
            Event::Rule => {
                self.blank_line();
                self.lines.push(Line::from(Span::styled(
                    "─".repeat(self.width.min(60)),
                    Style::default().fg(self.theme.muted),
                )));
                self.blank_line();
            }
            Event::TaskListMarker(checked) => {
                let marker = if checked { "[x] " } else { "[ ] " };
                self.ensure_prefix();
                self.push_span(Span::styled(
                    marker.to_string(),
                    Style::default().fg(self.theme.peach),
                ));
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                // Raw HTML is shown as literal text, never interpreted.
                self.push_text(html.trim());
            }
            _ => {}
        }
    }

    fn start_tag(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {}
            Tag::Heading { level, .. } => {
                self.blank_line();
                self.heading = Some(match level {
                    pulldown_cmark::HeadingLevel::H1 => 1,
                    pulldown_cmark::HeadingLevel::H2 => 2,
                    pulldown_cmark::HeadingLevel::H3 => 3,
                    pulldown_cmark::HeadingLevel::H4 => 4,
                    pulldown_cmark::HeadingLevel::H5 => 5,
                    pulldown_cmark::HeadingLevel::H6 => 6,
                });
            }
            Tag::BlockQuote(_) => {
                self.blank_line();
                self.quote_depth += 1;
            }
            Tag::CodeBlock(kind) => {
                self.start_block();
                let language = match kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().unwrap_or("").to_string()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                self.code_block = Some((language, String::new()));
            }
            Tag::List(start) => {
                if self.list_stack.is_empty() {
                    self.start_block();
                }
                // Seeded one below the start so the first item shows the
                // given number after the increment in Tag::Item.
                self.list_stack.push(start.map(|number| number - 1));
            }
            Tag::Item => {
                self.start_block();
                if let Some(Some(number)) = self.list_stack.last_mut() {
                    *number += 1;
                }
            }
            Tag::Emphasis => self.style.italic = true,
            Tag::Strong => self.style.bold = true,
            Tag::Strikethrough => {}
            Tag::Link { dest_url, .. } => {
                self.style.link = true;
                self.link_target = Some(dest_url.to_string());
            }
            Tag::Table(_) => {
                self.table = Some(TableState::default());
            }
            Tag::TableHead => {
                if let Some(table) = &mut self.table {
                    table.cell.clear();
                }
            }
            Tag::TableRow => {
                if let Some(table) = &mut self.table {
                    table.row.clear();
                }
            }
            Tag::TableCell => {
                if let Some(table) = &mut self.table {
                    table.cell.clear();
                }
            }
            _ => {}
        }
    }

    fn end_tag(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => {
                if !self.current.is_empty() {
                    self.flush_line();
                }
                if self.list_stack.is_empty() && self.quote_depth == 0 {
                    self.lines.push(Line::from(""));
                }
            }
            TagEnd::Heading(_) => {
                self.flush_line();
                self.heading = None;
                self.lines.push(Line::from(""));
            }
            TagEnd::BlockQuote(_) => {
                self.quote_depth = self.quote_depth.saturating_sub(1);
                self.blank_line();
            }
            TagEnd::CodeBlock => {
                if let Some((language, source)) = self.code_block.take() {
                    self.render_code_block(&language, &source);
                }
            }
            TagEnd::List(_) => {
                self.list_stack.pop();
                if self.list_stack.is_empty() {
                    self.lines.push(Line::from(""));
                }
            }
            TagEnd::Item => {
                if !self.current.is_empty() {
                    self.flush_line();
                }
            }
            TagEnd::Emphasis => self.style.italic = false,
            TagEnd::Strong => self.style.bold = false,
            TagEnd::Link => {
                self.style.link = false;
                if let Some(target) = self.link_target.take() {
                    if target.starts_with("http") {
                        self.push_span(Span::styled(
                            format!(" ({target})"),
                            Style::default().fg(self.theme.muted),
                        ));
                    }
                }
            }
            TagEnd::TableHead => {
                if let Some(table) = &mut self.table {
                    table.finish_row();
                    table.header_rows = table.rows.len();
                }
            }
            TagEnd::TableRow => {
                if let Some(table) = &mut self.table {
                    table.finish_row();
                }
            }
            TagEnd::TableCell => {
                if let Some(table) = &mut self.table {
                    let cell = std::mem::take(&mut table.cell);
                    table.row.push(cell.trim().to_string());
                }
            }
            TagEnd::Table => self.render_table(),
            _ => {}
        }
    }

    fn render_code_block(&mut self, language: &str, source: &str) {
        let theme = self.theme;
        let background = theme.code_bg;
        let label = if language.is_empty() {
            "code".to_string()
        } else {
            language.to_string()
        };
        self.code_blocks.push(CodeBlock {
            language: label.clone(),
            source: source.to_string(),
        });
        self.code_header_lines.push(self.lines.len());
        // Header row: language label on a distinct background.
        self.lines.push(code_header_line(&label, self.width, theme));
        let highlighted = if self.highlight {
            highlight(source, language)
        } else {
            None
        };
        match highlighted {
            Some(rows) => {
                for row in rows {
                    let mut spans = vec![Span::styled(
                        format!("{} ", if self.quote_depth > 0 { "│" } else { " " }),
                        Style::default().fg(theme.iris).bg(background),
                    )];
                    let mut used = 1usize;
                    for (text, color) in row {
                        used += text.chars().count();
                        spans.push(Span::styled(
                            text,
                            Style::default().fg(color).bg(background),
                        ));
                    }
                    // Pad every row, including blank ones, to one rectangle.
                    if used < self.width {
                        spans.push(Span::styled(
                            " ".repeat(self.width - used),
                            Style::default().bg(background),
                        ));
                    }
                    self.lines.push(Line::from(spans));
                }
            }
            None => {
                for source_line in source.trim_end_matches('\n').split('\n') {
                    self.lines.push(code_source_line(
                        source_line,
                        self.width,
                        self.quote_depth > 0,
                        theme,
                    ));
                }
            }
        }
        self.lines.push(code_padding_line(self.width, theme));
        self.lines.push(Line::from(""));
    }
}

/// Header row of a fenced code block: the language label on the accent
/// background. Shared with the incremental streaming renderer so both produce
/// exactly the same rows.
pub fn code_header_line(label: &str, width: usize, theme: &Theme) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!(" {label} "),
            Style::default()
                .fg(theme.ink)
                .bg(theme.iris)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            " ".repeat(width.saturating_sub(label.chars().count() + 2)),
            Style::default().bg(theme.code_bg),
        ),
    ])
}

/// One unhighlighted source row of a fenced code block, padded to the full
/// reading width so the block stays one rectangle.
pub fn code_source_line(text: &str, width: usize, quoted: bool, theme: &Theme) -> Line<'static> {
    let background = theme.code_bg;
    let mut spans = vec![Span::styled(
        format!("{} ", if quoted { "│" } else { " " }),
        Style::default().fg(theme.iris).bg(background),
    )];
    spans.push(Span::styled(
        text.to_string(),
        Style::default().fg(theme.text).bg(background),
    ));
    let used = text.chars().count() + 1;
    if used < width {
        spans.push(Span::styled(
            " ".repeat(width - used),
            Style::default().bg(background),
        ));
    }
    Line::from(spans)
}

/// Closing padding row of a fenced code block.
pub fn code_padding_line(width: usize, theme: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        " ".repeat(width),
        Style::default().bg(theme.code_bg),
    ))
}

/// Split into words while keeping trailing spaces, so joins are lossless.
fn split_words(text: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b' ' && index + 1 < bytes.len() && bytes[index + 1] != b' ' {
            words.push(&text[start..=index]);
            start = index + 1;
        }
    }
    if start < text.len() {
        words.push(&text[start..]);
    }
    words
}

fn syntax_set() -> &'static syntect::parsing::SyntaxSet {
    static SET: OnceLock<syntect::parsing::SyntaxSet> = OnceLock::new();
    SET.get_or_init(syntect::parsing::SyntaxSet::load_defaults_newlines)
}

fn syntax_theme() -> &'static syntect::highlighting::Theme {
    static THEME: OnceLock<syntect::highlighting::Theme> = OnceLock::new();
    THEME.get_or_init(|| {
        syntect::highlighting::ThemeSet::load_defaults()
            .themes
            .remove("base16-ocean.dark")
            .expect("bundled theme exists")
    })
}

fn normalize_language(language: &str) -> String {
    match language.to_ascii_lowercase().as_str() {
        "rs" => "Rust",
        "py" | "python" => "Python",
        "c" | "h" => "C",
        "cpp" | "c++" | "cc" | "hpp" => "C++",
        "js" | "javascript" | "mjs" => "JavaScript",
        "ts" | "typescript" => "TypeScript",
        "json" => "JSON",
        "sh" | "bash" | "shell" | "zsh" | "console" | "powershell" | "ps1" => {
            "Bourne Again Shell (bash)"
        }
        "md" | "markdown" => "Markdown",
        "toml" => "TOML",
        "yaml" | "yml" => "YAML",
        "sql" => "SQL",
        "html" => "HTML",
        "css" => "CSS",
        other => other,
    }
    .to_string()
}

/// Highlight `source`; returns rows of styled runs. `None` when the language is
/// unknown, the block is too large or highlighting fails - the caller then
/// renders plain text.
pub fn highlight(
    source: &str,
    language: &str,
) -> Option<Vec<Vec<(String, ratatui::style::Color)>>> {
    if source.len() > MAX_HIGHLIGHT_BYTES {
        return None;
    }
    let set = syntax_set();
    let normalized = normalize_language(language);
    let syntax = set
        .find_syntax_by_token(&normalized)
        .or_else(|| set.find_syntax_by_extension(&normalized))?;
    use syntect::easy::HighlightLines;
    let mut highlighter = HighlightLines::new(syntax, syntax_theme());
    let mut rows = Vec::new();
    for line in syntect::util::LinesWithEndings::from(source) {
        let ranges = highlighter.highlight_line(line, set).ok()?;
        let mut row = Vec::new();
        for (style, text) in ranges {
            let text = text.trim_end_matches('\n').to_string();
            if text.is_empty() {
                continue;
            }
            let color = style.foreground;
            row.push((text, ratatui::style::Color::Rgb(color.r, color.g, color.b)));
        }
        rows.push(row);
    }
    Some(rows)
}

/// Render Markdown to lines. `complete` controls highlighting: streaming
/// tails skip it because their fences are often unfinished.
pub fn render(text: &str, width: usize, theme: &Theme, complete: bool) -> RenderedMarkdown {
    let clean = sanitize(text);
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    let mut renderer = Renderer::new(theme, width, complete);
    for event in Parser::new_ext(&clean, options) {
        renderer.handle(event);
    }
    if !renderer.current.is_empty() {
        renderer.flush_line();
    }
    while renderer.lines.last().map(|line| line.spans.is_empty()) == Some(true) {
        renderer.lines.pop();
    }
    RenderedMarkdown {
        lines: renderer.lines,
        code_blocks: renderer.code_blocks,
        code_header_lines: renderer.code_header_lines,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(lines: &[Line<'_>]) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn render_text(markdown: &str) -> String {
        flat(&render(markdown, 80, &Theme::graphite(), true).lines)
    }

    #[test]
    fn headings_bold_italic_and_inline_code_render() {
        let text = render_text("# Title\n\nSome **bold** and *italic* and `code`.\n");
        assert!(text.contains("Title"));
        assert!(text.contains("bold"));
        assert!(text.contains("italic"));
        assert!(text.contains("code"));
        assert!(!text.contains('#'), "heading marker is not shown literally");
        assert!(
            !text.contains("**"),
            "bold delimiters are not shown literally"
        );
        assert!(!text.contains('`'), "inline code backticks are not shown");
    }

    #[test]
    fn lists_are_nested_and_numbered() {
        let text = render_text("- first\n- second\n  1. nested\n- third\n");
        assert!(text.contains("• first"));
        assert!(text.contains("1. nested"));
        assert!(text.contains("• third"));
    }

    #[test]
    fn tables_render_aligned_rows() {
        let text = render_text("| Name | Value |\n|---|---|\n| a | 1 |\n| longer | 22 |\n");
        assert!(text.contains("Name"));
        assert!(text.contains("longer"));
        assert!(text.contains('│'));
        assert!(text.contains('│'));
    }

    #[test]
    fn blockquotes_and_rules_render() {
        let text = render_text("> quoted wisdom\n\n---\n");
        assert!(text.contains("│ quoted wisdom"));
        assert!(text.contains('│'));
    }

    #[test]
    fn links_show_text_and_target() {
        let text = render_text("See [the docs](https://subq.ai/docs).\n");
        assert!(text.contains("the docs"));
        assert!(text.contains("https://subq.ai/docs"));
    }

    #[test]
    fn fenced_code_blocks_capture_exact_source() {
        let source = "fn main() {\n    println!(\"hi\");\n}\n";
        let rendered = render(
            &format!("```rust\n{source}```\n"),
            80,
            &Theme::graphite(),
            true,
        );
        assert_eq!(rendered.code_blocks.len(), 1);
        assert_eq!(rendered.code_blocks[0].language, "rust");
        assert_eq!(rendered.code_blocks[0].source, source);
        let text = flat(&rendered.lines);
        assert!(text.contains("rust"), "language label");
        assert!(text.contains("println!"));
        assert!(text.contains("    "), "indentation preserved");
    }

    #[test]
    fn incomplete_fence_streams_without_panicking() {
        let rendered = render(
            "```python\ndef f():\n    return 1",
            80,
            &Theme::graphite(),
            false,
        );
        let text = flat(&rendered.lines);
        assert!(text.contains("def f():"));
        assert_eq!(rendered.code_blocks.len(), 1);
    }

    #[test]
    fn multiple_code_blocks_are_all_collected() {
        let doc = "```json\n{\"a\":1}\n```\n\ntext\n\n```cpp\nint x = 0;\n```\n";
        let rendered = render(doc, 80, &Theme::graphite(), true);
        assert_eq!(rendered.code_blocks.len(), 2);
        assert_eq!(rendered.code_blocks[0].language, "json");
        assert_eq!(rendered.code_blocks[1].language, "cpp");
    }

    #[test]
    fn control_sequences_from_model_output_are_stripped() {
        let text = sanitize("safe\u{1b}[31mred\u{1b}[0m and\u{7} bell");
        assert!(!text.contains('\u{1b}'));
        assert!(!text.contains('\u{7}'));
        assert!(text.contains("safe"));
        let rendered = render_text("evil \u{1b}]0;title\u{7} text");
        assert!(!rendered.contains('\u{1b}'));
    }

    #[test]
    fn raw_html_is_shown_literally_not_interpreted() {
        let text = render_text("<script>alert(1)</script>\n");
        assert!(text.contains("<script>"));
    }

    #[test]
    fn unicode_content_survives() {
        let text = render_text("日本語 and ∞ and 🎉\n");
        assert!(text.contains("日本語"));
        assert!(text.contains("∞"));
        assert!(text.contains("🎉"));
    }

    #[test]
    fn highlighting_is_available_for_common_languages_and_bounded() {
        for (lang, code) in [
            ("rust", "fn main() { let x = 1; }"),
            ("python", "def f():\n    return 1"),
            ("c", "int main(void) { return 0; }"),
            ("cpp", "#include <vector>\nint main() {}"),
            ("javascript", "const x = () => 1;"),
            ("json", "{\"a\": 1}"),
            ("bash", "echo hello"),
        ] {
            assert!(highlight(code, lang).is_some(), "{lang} should highlight");
        }
        let huge = "x".repeat(MAX_HIGHLIGHT_BYTES + 1);
        assert!(
            highlight(&huge, "rust").is_none(),
            "large blocks stay unhighlighted"
        );
    }

    #[test]
    fn long_lines_and_narrow_widths_do_not_panic() {
        let long = format!("{} trailing", "word ".repeat(200));
        let rendered = render(&long, 30, &Theme::graphite(), true);
        assert!(!rendered.lines.is_empty());
    }
}
