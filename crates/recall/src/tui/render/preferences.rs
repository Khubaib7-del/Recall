//! Preferences overlay: history storage and reduced motion.
//!
//! Fully opaque, one row per preference, keyboard and mouse accessible. The
//! geometry comes from [`crate::tui::layout`] so the drawn rows and the hit
//! regions can never disagree.

use crate::session_store::HistoryMode;
use crate::tui::app::AppState;
use crate::tui::layout;
use crate::tui::theme::Theme;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

/// Selectable preference rows.
pub const ROWS: u16 = 3;

pub fn label(index: usize) -> &'static str {
    match index {
        0 => "History storage",
        1 => "Reduced motion",
        2 => "Startup",
        _ => "",
    }
}

pub fn value(state: &AppState, index: usize) -> String {
    match index {
        0 => match state.history_mode {
            HistoryMode::Local => String::from("local (SQLite)"),
            HistoryMode::SessionOnly => String::from("session only"),
        },
        1 => String::from(if state.reduced_motion { "on" } else { "off" }),
        2 => state.startup.label().to_string(),
        _ => String::new(),
    }
}

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme, frame_area: Rect) {
    if !state.preferences_open {
        return;
    }
    let area = crate::tui::render::sidebar::conversation_area(state, frame_area);
    let rect = layout::preferences_rect(area, ROWS);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.iris))
        .style(Style::default().bg(theme.slate))
        .title(Span::styled(
            " Preferences ",
            Style::default().fg(theme.peach),
        ));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let mut lines = Vec::new();
    for index in 0..ROWS as usize {
        let selected = index == state.preferences_selected;
        let hovered = state.preferences_hover == Some(index);
        let style = if selected {
            Style::default()
                .fg(theme.ink)
                .bg(theme.peach)
                .add_modifier(Modifier::BOLD)
        } else if hovered {
            Style::default().fg(theme.ink).bg(theme.iris)
        } else {
            Style::default().fg(theme.text).bg(theme.slate)
        };
        lines.push(Line::from(vec![
            Span::styled(format!(" {:<18}", label(index)), style),
            Span::styled(value(state, index), style.remove_modifier(Modifier::BOLD)),
        ]));
    }
    lines.push(Line::from(Span::styled(
        " ↑/↓ move · Enter toggle · Esc close",
        Style::default().fg(theme.muted),
    )));
    frame.render_widget(Paragraph::new(lines), inner);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn state() -> AppState {
        let mut state = AppState::new(true, 100, 30);
        state.screen = crate::tui::app::Screen::Chat;
        state.preferences_open = true;
        state
    }

    fn render(state: &AppState) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
        terminal
            .draw(|frame| draw(frame, state, &Theme::graphite(), frame.area()))
            .expect("draw");
        let content = &terminal.backend().buffer().content;
        content
            .chunks(100)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect())
            .collect()
    }

    #[test]
    fn shows_both_preferences_and_their_real_values() {
        let mut state = state();
        state.history_mode = HistoryMode::SessionOnly;
        state.reduced_motion = true;
        let rows = render(&state).join("\n");
        assert!(rows.contains("History storage"));
        assert!(rows.contains("session only"));
        assert!(rows.contains("Reduced motion"));
        assert!(rows.contains("on"));
    }

    #[test]
    fn overlay_is_opaque_over_conversation_text() {
        let mut state = state();
        state.transcript.push(crate::tui::app::TranscriptEntry::new(
            crate::tui::app::ChatRole::User,
            "SECRET CONVERSATION CONTENT",
        ));
        let rows = render(&state);
        let area = Rect::new(0, 0, 100, 30);
        let rect = layout::preferences_rect(area, ROWS);
        for row in rect.y..rect.y + rect.height {
            let inside: String = rows[row as usize]
                .chars()
                .skip(rect.x as usize)
                .take(rect.width as usize)
                .collect();
            assert!(
                !inside.contains("SECRET") && !inside.contains("CONVERSATION"),
                "row {row} bleeds through: {inside:?}"
            );
        }
    }

    #[test]
    fn hit_testing_matches_the_drawn_rows() {
        let area = Rect::new(0, 0, 100, 30);
        let rect = layout::preferences_rect(area, ROWS);
        for index in 0..ROWS {
            assert_eq!(
                layout::preferences_row_at(area, ROWS, rect.x + 2, rect.y + 1 + index),
                Some(index as usize)
            );
        }
        assert_eq!(
            layout::preferences_row_at(area, ROWS, rect.x + 2, rect.y),
            None,
            "border row"
        );
        assert_eq!(
            layout::preferences_row_at(area, ROWS, rect.x + 1, rect.y + ROWS + 1),
            None,
            "hint row"
        );
    }
}
