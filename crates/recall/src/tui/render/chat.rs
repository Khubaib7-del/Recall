//! Chat workspace: header, transcript, status, composer, footer and palette.
//!
//! Rendering is read-only. The only mutable part is [`TranscriptCache`],
//! which keeps completed messages wrapped at the current width so streaming
//! only re-wraps the message being generated.

use crate::tui::app::{AppState, ChatPhase, ChatRole, TranscriptEntry};
use crate::tui::commands;
use crate::tui::layout;
use crate::tui::logo;
use crate::tui::theme::{space, Theme};
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Wrapped lines for every completed message at one width; the last entry is
/// re-wrapped every frame because it is the one being streamed into.
#[derive(Debug, Default)]
pub struct TranscriptCache {
    width: u16,
    stable: Vec<Vec<String>>,
    /// Measured (total wrapped lines, view height) of the last frame. The
    /// loop feeds this back to the reducer so scrolling clamps exactly.
    pub viewport: Option<(usize, usize)>,
}

impl TranscriptCache {
    pub fn wrapped(&mut self, entries: &[TranscriptEntry], width: u16) -> Vec<Vec<String>> {
        if self.width != width {
            self.width = width;
            self.stable.clear();
        }
        let stable_len = entries.len().saturating_sub(1);
        if self.stable.len() > stable_len {
            self.stable.truncate(stable_len);
        }
        for entry in &entries[self.stable.len()..stable_len] {
            self.stable.push(wrap_text(&entry.text, width as usize));
        }
        let mut all = self.stable.clone();
        if let Some(last) = entries.last() {
            all.push(wrap_text(&last.text, width as usize));
        }
        all
    }
}

/// Word-wrap text by display width, preserving explicit newlines and
/// hard-splitting words that do not fit. Unicode-width aware.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        if raw.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut line = String::new();
        let mut line_width = 0usize;
        for word in raw.split_inclusive(' ') {
            let word_width = UnicodeWidthStr::width(word);
            if line_width + word_width <= width {
                line.push_str(word);
                line_width += word_width;
                continue;
            }
            if !line.is_empty() {
                out.push(std::mem::take(&mut line));
                line_width = 0;
            }
            let mut rest = word;
            loop {
                let rest_width = UnicodeWidthStr::width(rest);
                if rest_width <= width {
                    line.push_str(rest);
                    line_width = rest_width;
                    break;
                }
                let mut taken = 0usize;
                let mut split = 0usize;
                for (index, character) in rest.char_indices() {
                    let char_width = UnicodeWidthChar::width(character).unwrap_or(0);
                    if taken + char_width > width {
                        break;
                    }
                    taken += char_width;
                    split = index + character.len_utf8();
                }
                if split == 0 {
                    break;
                }
                out.push(rest[..split].to_string());
                rest = &rest[split..];
            }
        }
        out.push(line);
    }
    out
}

fn header_line(state: &AppState, theme: &Theme) -> Line<'static> {
    let mut spans = vec![
        logo::inline_mark(theme),
        Span::styled(
            " Recall",
            Style::default()
                .fg(theme.peach)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("  /  ", Style::default().fg(theme.muted)),
        Span::styled(state.project.clone(), Style::default().fg(theme.text)),
    ];
    if let Some(branch) = &state.branch {
        spans.push(Span::styled("  ", Style::default()));
        spans.push(Span::styled(
            branch.clone(),
            Style::default().fg(theme.iris),
        ));
    }
    spans.push(Span::styled(
        format!("  ·  {}  ·  {}", "Savant 1.4", state.connection.label),
        Style::default().fg(theme.muted),
    ));
    Line::from(spans)
}

fn entry_lines(
    role: ChatRole,
    wrapped: &[String],
    cancelled: bool,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let (marker, color) = match role {
        ChatRole::User => ("› ", theme.peach),
        ChatRole::Assistant => ("∞ ", theme.mint),
    };
    let mut lines = Vec::new();
    for (index, row) in wrapped.iter().enumerate() {
        let prefix = if index == 0 { marker } else { "  " };
        lines.push(Line::from(vec![
            Span::styled(prefix, Style::default().fg(color)),
            Span::styled(row.clone(), Style::default().fg(theme.text)),
        ]));
    }
    if cancelled {
        lines.push(Line::from(Span::styled(
            "  [cancelled]",
            Style::default().fg(theme.rose),
        )));
    }
    lines
}

fn status_line(state: &AppState, theme: &Theme) -> Line<'static> {
    let (label, color) = match &state.chat_phase {
        ChatPhase::Idle => ("idle", theme.muted),
        ChatPhase::Connecting { .. } => ("connecting", theme.iris),
        ChatPhase::Waiting { .. } => ("waiting for response", theme.iris),
        ChatPhase::Generating { .. } => ("generating", theme.mint),
        ChatPhase::Completed { .. } => ("completed", theme.mint),
        ChatPhase::Cancelled { .. } => ("cancelled", theme.rose),
        ChatPhase::Failed { .. } => ("failed", theme.rose),
    };
    let mut spans = vec![Span::styled(
        format!(" {label}"),
        Style::default().fg(color),
    )];
    if let Some(started) = state.chat_phase.started_ms() {
        let elapsed = state.elapsed_ms.saturating_sub(started);
        spans.push(Span::styled(
            format!("  {:.1}s", elapsed as f64 / 1000.0),
            Style::default().fg(theme.muted),
        ));
    }
    if let ChatPhase::Completed { elapsed_ms, .. } = &state.chat_phase {
        spans.push(Span::styled(
            format!("  {:.1}s", *elapsed_ms as f64 / 1000.0),
            Style::default().fg(theme.muted),
        ));
    }
    if let ChatPhase::Failed { message, .. } = &state.chat_phase {
        spans.push(Span::styled(
            format!("  {message}"),
            Style::default().fg(theme.rose),
        ));
    }
    if let Some(usage) = &state.last_usage {
        let prompt = usage
            .prompt_tokens
            .map(|value| value.to_string())
            .unwrap_or_else(|| String::from("unmeasured"));
        let completion = usage
            .completion_tokens
            .map(|value| value.to_string())
            .unwrap_or_else(|| String::from("unmeasured"));
        spans.push(Span::styled(
            format!("  · tokens in {prompt} out {completion}"),
            Style::default().fg(theme.muted),
        ));
    }
    Line::from(spans)
}

fn composer_lines(state: &AppState, rows: u16, theme: &Theme) -> Vec<Line<'static>> {
    let lines = state.composer.lines();
    let (cursor_line, cursor_column) = state.composer.cursor_position();
    let rows = rows.max(1) as usize;
    let start = cursor_line.saturating_sub(rows.saturating_sub(1));
    let mut out = Vec::new();
    for (index, text) in lines.iter().enumerate().skip(start).take(rows) {
        let mut spans = Vec::new();
        if index == start {
            spans.push(Span::styled(" › ", Style::default().fg(theme.peach)));
        } else {
            spans.push(Span::styled("   ", Style::default()));
        }
        if index == cursor_line {
            let (before, after) = split_at_column(text, cursor_column);
            spans.push(Span::styled(before, Style::default().fg(theme.text)));
            if state.blink_on {
                spans.push(Span::styled(" ", Style::default().bg(theme.iris)));
            }
            spans.push(Span::styled(after, Style::default().fg(theme.text)));
        } else {
            spans.push(Span::styled(text.clone(), Style::default().fg(theme.text)));
        }
        out.push(Line::from(spans));
    }
    out
}

fn split_at_column(text: &str, column: usize) -> (String, String) {
    let split = text
        .char_indices()
        .nth(column)
        .map(|(index, _)| index)
        .unwrap_or(text.len());
    (text[..split].to_string(), text[split..].to_string())
}

fn footer_line(state: &AppState, theme: &Theme) -> Line<'static> {
    let hint = if state.palette_open {
        "type to filter · ↑/↓ choose · Enter run · Esc close"
    } else if state.chat_phase.is_active() {
        "Esc cancel · PgUp/PgDn scroll · End jump to latest"
    } else {
        "Enter send · Alt+Enter newline · / commands · Ctrl+K palette · PgUp/PgDn scroll"
    };
    Line::from(Span::styled(
        format!(" {hint}"),
        Style::default().fg(theme.muted),
    ))
}

fn draw_palette(frame: &mut Frame, state: &AppState, theme: &Theme) {
    let matches: Vec<commands::Command> = {
        let query = state.palette_query.trimmed();
        if query.is_empty() {
            commands::COMMANDS.to_vec()
        } else {
            let prefix = if query.starts_with('/') {
                query
            } else {
                format!("/{query}")
            };
            commands::matching(&prefix)
        }
    };
    let rect = layout::palette_rect(
        frame.area().width,
        frame.area().height,
        matches.len() as u16,
    );
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.iris))
        .title(Span::styled(
            " command palette ",
            Style::default().fg(theme.peach),
        ));
    let mut lines = vec![Line::from(vec![
        Span::styled("/", Style::default().fg(theme.iris)),
        Span::styled(state.palette_query.text(), Style::default().fg(theme.text)),
    ])];
    for (index, command) in matches.iter().enumerate() {
        let selected = index == state.palette_selected;
        let style = if selected {
            Style::default()
                .fg(theme.ink)
                .bg(theme.peach)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.text)
        };
        lines.push(Line::from(Span::styled(
            format!(" {:<10} {}", command.name, command.description),
            style,
        )));
    }
    frame.render_widget(Paragraph::new(lines).block(block), rect);
}

fn draw_autocomplete(frame: &mut Frame, state: &AppState, theme: &Theme, composer_rows: u16) {
    let suggestions = crate::tui::app::slash_suggestions(state);
    if suggestions.is_empty() || state.palette_open {
        return;
    }
    let rect = layout::autocomplete_rect(
        frame.area().width,
        frame.area().height,
        composer_rows,
        suggestions.len() as u16,
    );
    frame.render_widget(Clear, rect);
    let lines: Vec<Line> = suggestions
        .iter()
        .enumerate()
        .map(|(index, command)| {
            let selected = index == state.slash_selected;
            let style = if selected {
                Style::default().fg(theme.ink).bg(theme.iris)
            } else {
                Style::default().fg(theme.text).bg(theme.slate)
            };
            Line::from(Span::styled(
                format!(" {:<10} {}", command.name, command.description),
                style,
            ))
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), rect);
}

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme, cache: &mut TranscriptCache) {
    let area = frame.area();
    let composer_rows = layout::composer_rows(state.composer.lines().len() as u16);

    frame.render_widget(
        Paragraph::new(header_line(state, theme)),
        Rect {
            x: 0,
            y: 0,
            width: area.width,
            height: 1,
        },
    );

    let transcript_rect = layout::chat_transcript_rect(area.width, area.height, composer_rows);
    let width = transcript_rect.width.saturating_sub(4 * space::XS) as usize;

    if state.transcript.is_empty() {
        let art = logo::rope_lines(theme);
        let art_height = art.len() as u16;
        let start = transcript_rect.y + transcript_rect.height.saturating_sub(9) / 2;
        let art_area = Rect {
            x: transcript_rect.width.saturating_sub(22) / 2,
            y: start,
            width: 22,
            height: art_height,
        };
        frame.render_widget(Paragraph::new(art), art_area);
        let text_area = Rect {
            x: transcript_rect.x,
            y: start + art_height + 1,
            width: transcript_rect.width,
            height: 2,
        };
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(Span::styled(
                    "What are we building?",
                    Style::default()
                        .fg(theme.peach)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    "Ask anything, or type / for commands",
                    Style::default().fg(theme.muted),
                )),
            ])
            .alignment(Alignment::Center),
            text_area,
        );
    } else {
        let wrapped = cache.wrapped(&state.transcript, width as u16);
        let heights: Vec<usize> = wrapped.iter().map(|lines| lines.len() + 1).collect();
        let total: usize = heights.iter().sum();
        let view = transcript_rect.height as usize;
        let max_offset = total.saturating_sub(view);
        let offset = if state.follow_tail {
            max_offset
        } else {
            state.scroll_top.min(max_offset)
        };
        cache.viewport = Some((total, view));
        let mut rows: Vec<Line> = Vec::new();
        let mut position = 0usize;
        for (index, entry) in state.transcript.iter().enumerate() {
            let height = heights[index];
            if position + height <= offset {
                position += height;
                continue;
            }
            if position >= offset + view {
                break;
            }
            let lines = entry_lines(entry.role, &wrapped[index], entry.cancelled, theme);
            for (line_index, line) in lines.into_iter().enumerate() {
                let global = position + line_index;
                if global >= offset && global < offset + view {
                    rows.push(line);
                }
            }
            rows.push(Line::from(""));
            position += height;
        }
        frame.render_widget(
            Paragraph::new(rows),
            Rect {
                x: space::XS * 2,
                y: transcript_rect.y,
                width: transcript_rect.width.saturating_sub(space::XS * 4),
                height: transcript_rect.height,
            },
        );

        // Subtle scrollbar when the transcript overflows.
        if total > view && view > 0 {
            let track_x = transcript_rect.x + transcript_rect.width.saturating_sub(1);
            let thumb = (view * view / total).max(1);
            let thumb_top = offset
                .saturating_mul(view - thumb)
                .checked_div(max_offset)
                .unwrap_or(0);
            for row in 0..view {
                let in_thumb = row >= thumb_top && row < thumb_top + thumb;
                let (symbol, style) = if in_thumb {
                    ("█", Style::default().fg(theme.iris))
                } else {
                    ("│", Style::default().fg(theme.slate))
                };
                frame.buffer_mut().set_string(
                    track_x,
                    transcript_rect.y + row as u16,
                    symbol,
                    style,
                );
            }
        }

        // Jump-to-latest appears only when the user scrolled away.
        if !state.follow_tail {
            let rect = layout::jump_button_rect(area.width, area.height, composer_rows);
            frame.render_widget(
                ratatui::widgets::Paragraph::new(Span::styled(
                    " ↓ latest  ",
                    Style::default()
                        .fg(theme.ink)
                        .bg(theme.peach)
                        .add_modifier(Modifier::BOLD),
                )),
                rect,
            );
        }
    }

    frame.render_widget(
        Paragraph::new(status_line(state, theme)),
        layout::chat_status_rect(area.width, area.height, composer_rows),
    );
    frame.render_widget(
        Paragraph::new(composer_lines(state, composer_rows, theme)),
        layout::chat_composer_rect(area.width, area.height, composer_rows),
    );
    frame.render_widget(
        Paragraph::new(footer_line(state, theme)),
        layout::chat_footer_rect(area.width, area.height),
    );

    draw_autocomplete(frame, state, theme, composer_rows);
    if state.palette_open {
        draw_palette(frame, state, theme);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::TranscriptEntry;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn render_at(state: &AppState, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        let mut cache = TranscriptCache::default();
        terminal
            .draw(|frame| draw(frame, state, &Theme::graphite(), &mut cache))
            .expect("draw");
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    fn chat_state() -> AppState {
        let mut state = AppState::new(true, 100, 30);
        state.screen = crate::tui::app::Screen::Chat;
        state.connection = crate::tui::app::ConnectionView::stored();
        state.branch = Some(String::from("main"));
        state
    }

    #[test]
    fn empty_state_prompts_and_composer_is_visible() {
        let text = render_at(&chat_state(), 100, 30);
        assert!(text.contains("What are we building?"));
        assert!(text.contains("Ask anything"));
        assert!(text.contains("Recall"));
        assert!(text.contains("main"));
    }

    #[test]
    fn messages_are_distinct_and_wrapped() {
        let mut state = chat_state();
        state
            .transcript
            .push(TranscriptEntry::new(ChatRole::User, "hello there"));
        state.transcript.push(TranscriptEntry::new(
            ChatRole::Assistant,
            &"word ".repeat(60),
        ));
        let text = render_at(&state, 80, 24);
        assert!(text.contains("› hello there"));
        assert!(text.contains("∞ word"));
    }

    #[test]
    fn renders_at_preview_sizes() {
        let mut state = chat_state();
        state
            .transcript
            .push(TranscriptEntry::new(ChatRole::User, "hello"));
        state
            .transcript
            .push(TranscriptEntry::new(ChatRole::Assistant, "hi"));
        for (w, h) in [(80, 24), (100, 30), (140, 40), (61, 19)] {
            let text = render_at(&state, w, h);
            assert!(text.contains("hello"), "{w}x{h}");
        }
    }

    #[test]
    fn wrap_is_unicode_width_aware() {
        let lines = wrap_text("ab 日本語 cd", 6);
        for line in &lines {
            assert!(UnicodeWidthStr::width(line.as_str()) <= 6, "{line:?}");
        }
        assert_eq!(lines.concat().replace(' ', ""), "ab日本語cd");
    }

    #[test]
    fn long_words_are_hard_split() {
        let lines = wrap_text(&"x".repeat(25), 10);
        assert_eq!(lines, vec!["xxxxxxxxxx", "xxxxxxxxxx", "xxxxx"]);
    }

    #[test]
    fn cache_reuses_stable_messages_and_rewraps_the_tail() {
        let mut cache = TranscriptCache::default();
        let mut entries = vec![
            TranscriptEntry::new(ChatRole::User, "first"),
            TranscriptEntry::new(ChatRole::Assistant, "partial"),
        ];
        let first = cache.wrapped(&entries, 40);
        entries[1].text.push_str(" more");
        let second = cache.wrapped(&entries, 40);
        assert_eq!(first[0], second[0]);
        assert_ne!(first[1], second[1]);
        let narrower = cache.wrapped(&entries, 10);
        assert!(narrower[0].len() >= first[0].len());
    }

    #[test]
    fn palette_shows_filtered_commands() {
        let mut state = chat_state();
        state.palette_open = true;
        state.palette_query.insert("lo");
        let text = render_at(&state, 100, 30);
        assert!(text.contains("/login"));
        assert!(text.contains("/logout"));
        assert!(!text.contains("/demo"));
        assert!(text.contains("command palette"));
    }

    #[test]
    fn cancelled_marker_is_visible() {
        let mut state = chat_state();
        let mut entry = TranscriptEntry::new(ChatRole::Assistant, "partial answer");
        entry.cancelled = true;
        state.transcript.push(entry);
        assert!(render_at(&state, 100, 30).contains("[cancelled]"));
    }
}
