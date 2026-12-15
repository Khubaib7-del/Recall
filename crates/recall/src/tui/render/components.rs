//! Reusable presentation components: headings, buttons, checkboxes, masked
//! inputs, feedback lines and navigation hints.
//!
//! Components are pure functions from data to styled [`Line`]s. They hold no
//! state and never touch the engine, which keeps screens declarative and the
//! visual language consistent.

use crate::tui::masked::MaskedInput;
use crate::tui::theme::Theme;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedbackKind {
    Info,
    Warning,
    Error,
    Success,
}

impl FeedbackKind {
    fn color(self, theme: &Theme) -> ratatui::style::Color {
        match self {
            FeedbackKind::Info => theme.iris,
            FeedbackKind::Warning => theme.peach,
            FeedbackKind::Error => theme.rose,
            FeedbackKind::Success => theme.mint,
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            FeedbackKind::Info => "· ",
            FeedbackKind::Warning => "! ",
            FeedbackKind::Error => "✗ ",
            FeedbackKind::Success => "✓ ",
        }
    }
}

pub fn heading(text: &str, theme: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        text.to_string(),
        Style::default()
            .fg(theme.peach)
            .add_modifier(Modifier::BOLD),
    ))
}

pub fn subtitle(text: &str, theme: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        text.to_string(),
        Style::default().fg(theme.muted),
    ))
}

pub fn section_label(text: &str, theme: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        text.to_string(),
        Style::default().fg(theme.iris),
    ))
}

/// A focusable button. `focused` is the keyboard selection; `hovered` is the
/// pointer. Focus wins visually when both are set.
pub fn button(label: &str, focused: bool, hovered: bool, theme: &Theme) -> Line<'static> {
    let style = if focused {
        Style::default()
            .fg(theme.ink)
            .bg(theme.peach)
            .add_modifier(Modifier::BOLD)
    } else if hovered {
        Style::default().fg(theme.ink).bg(theme.iris)
    } else {
        Style::default().fg(theme.text).bg(theme.slate)
    };
    Line::from(Span::styled(format!(" {label} "), style))
}

pub fn checkbox(
    label: &str,
    checked: bool,
    focused: bool,
    hovered: bool,
    theme: &Theme,
) -> Line<'static> {
    let marker = if checked { "[x]" } else { "[ ]" };
    let style = if focused {
        Style::default()
            .fg(theme.peach)
            .add_modifier(Modifier::BOLD)
    } else if hovered {
        Style::default().fg(theme.iris)
    } else {
        Style::default().fg(theme.text)
    };
    Line::from(Span::styled(format!("{marker} {label}"), style))
}

/// Masked credential field. Only bullets are ever emitted; the cursor is a
/// reversed cell at the current position, optionally blinking.
pub fn masked_field(
    input: &MaskedInput,
    focused: bool,
    blink_visible: bool,
    width: usize,
    theme: &Theme,
) -> Line<'static> {
    let mask = input.mask();
    let mut spans = Vec::new();
    let chars: Vec<char> = mask.chars().collect();
    for (index, character) in chars.iter().enumerate() {
        let at_cursor = focused && index == input.cursor() && blink_visible;
        let style = if at_cursor {
            Style::default().fg(theme.ink).bg(theme.iris)
        } else {
            Style::default().fg(theme.text)
        };
        spans.push(Span::styled(character.to_string(), style));
    }
    if focused && input.cursor() == chars.len() && blink_visible {
        spans.push(Span::styled(" ", Style::default().bg(theme.iris)));
    }
    // The field is a fixed-width surface so the cursor area is well defined.
    let occupied: usize = chars.len() + usize::from(input.cursor() == chars.len());
    if occupied < width {
        spans.push(Span::styled(
            " ".repeat(width - occupied),
            Style::default().bg(theme.slate),
        ));
    }
    Line::from(spans)
}

pub fn feedback(kind: FeedbackKind, text: &str, theme: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        format!("{}{text}", kind.prefix()),
        Style::default().fg(kind.color(theme)),
    ))
}

pub fn navigation_hint(items: &[(&str, &str)], theme: &Theme) -> Line<'static> {
    let mut spans = Vec::new();
    for (index, (key, action)) in items.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(" · ", Style::default().fg(theme.muted)));
        }
        spans.push(Span::styled(
            (*key).to_string(),
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!(" {action}"),
            Style::default().fg(theme.muted),
        ));
    }
    Line::from(spans)
}

/// Keep the most informative tail of a long path or label: the last
/// `width` columns, prefixed with an ellipsis.
pub fn fit_tail(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    let mut tail: String = text
        .chars()
        .rev()
        .take(width.saturating_sub(1))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    tail.insert(0, '…');
    tail
}

#[cfg(test)]
mod tests {
    use super::*;

    const SENTINEL: &str = "sentinel-secret-9f2a";

    fn line_text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn masked_field_never_renders_the_value() {
        let mut input = MaskedInput::new();
        input.insert(SENTINEL);
        let line = masked_field(&input, true, true, 24, &Theme::graphite());
        let text = line_text(&line);
        assert!(!text.contains(SENTINEL));
        assert!(text.contains('•'));
    }

    #[test]
    fn masked_field_cursor_is_visible_only_when_focused_and_blink_on() {
        let mut input = MaskedInput::new();
        input.insert("ab");
        let theme = Theme::graphite();
        let visible = masked_field(&input, true, true, 8, &theme);
        let reversed = visible
            .spans
            .iter()
            .filter(|span| span.style.bg == Some(theme.iris))
            .count();
        assert_eq!(reversed, 1, "exactly one cursor cell");
        let hidden = masked_field(&input, true, false, 8, &theme);
        assert!(hidden
            .spans
            .iter()
            .all(|span| span.style.bg != Some(theme.iris)));
        let unfocused = masked_field(&input, false, true, 8, &theme);
        assert!(unfocused
            .spans
            .iter()
            .all(|span| span.style.bg != Some(theme.iris)));
    }

    #[test]
    fn button_states_are_distinct() {
        let theme = Theme::graphite();
        let plain = button("Connect", false, false, &theme);
        let focused = button("Connect", true, false, &theme);
        let hovered = button("Connect", false, true, &theme);
        assert_ne!(plain.spans[0].style, focused.spans[0].style);
        assert_ne!(plain.spans[0].style, hovered.spans[0].style);
        assert_ne!(focused.spans[0].style, hovered.spans[0].style);
    }

    #[test]
    fn checkbox_reflects_the_checked_state() {
        let theme = Theme::graphite();
        assert!(line_text(&checkbox("Save", true, false, false, &theme)).starts_with("[x]"));
        assert!(line_text(&checkbox("Save", false, false, false, &theme)).starts_with("[ ]"));
    }

    #[test]
    fn feedback_prefixes_match_kind() {
        let theme = Theme::graphite();
        assert!(line_text(&feedback(FeedbackKind::Error, "bad key", &theme)).starts_with("✗"));
        assert!(line_text(&feedback(FeedbackKind::Success, "saved", &theme)).starts_with("✓"));
        assert!(line_text(&feedback(FeedbackKind::Warning, "hmm", &theme)).starts_with("!"));
    }

    #[test]
    fn navigation_hint_lists_keys_and_actions() {
        let hint = navigation_hint(&[("Tab", "next"), ("Enter", "select")], &Theme::graphite());
        let text = line_text(&hint);
        assert!(text.contains("Tab next"));
        assert!(text.contains("Enter select"));
    }
}
