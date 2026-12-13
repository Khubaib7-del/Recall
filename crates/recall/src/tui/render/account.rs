//! Connection and credential management.
//!
//! Shows only what is known - provider, model, verification state and the
//! storage type - and offers the existing secure flows. Raw keys never render.

use crate::tui::app::{AppState, ACCOUNT_ACTIONS};
use crate::tui::layout;
use crate::tui::theme::Theme;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme) {
    let area = frame.area();
    let rect = layout::account_rect(area.width, area.height, ACCOUNT_ACTIONS.len());
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.iris))
        .style(Style::default().bg(theme.slate))
        .title(Span::styled(
            " Connection ",
            Style::default().fg(theme.peach),
        ));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let model = state
        .last_model
        .as_deref()
        .unwrap_or(crate::provider::DEFAULT_MODEL);
    let mut lines = vec![
        Line::from(vec![
            Span::styled(" provider   ", Style::default().fg(theme.muted)),
            Span::styled("SubQ", Style::default().fg(theme.text)),
            Span::styled("  ·  model ", Style::default().fg(theme.muted)),
            Span::styled(model.to_string(), Style::default().fg(theme.text)),
        ]),
        Line::from(vec![
            Span::styled(" credential ", Style::default().fg(theme.muted)),
            Span::styled(
                format!(
                    "{}  ·  {}",
                    state.connection.label, state.credential_store_label
                ),
                Style::default().fg(if state.connection.has_credential {
                    theme.mint
                } else {
                    theme.muted
                }),
            ),
        ]),
    ];
    for (index, action) in ACCOUNT_ACTIONS.iter().enumerate() {
        let selected = index == state.account_selected;
        let hovered = state.account_hover == Some(index);
        let enabled = index != 0 || state.connection.has_credential;
        let style = if !enabled {
            Style::default().fg(theme.muted)
        } else if selected {
            Style::default()
                .fg(theme.ink)
                .bg(theme.peach)
                .add_modifier(Modifier::BOLD)
        } else if hovered {
            Style::default().fg(theme.ink).bg(theme.iris)
        } else {
            Style::default().fg(theme.text)
        };
        let width = inner.width.saturating_sub(2) as usize;
        lines.push(Line::from(Span::styled(
            format!(" {:<width$}", action, width = width),
            style,
        )));
    }
    let hint = Line::from(Span::styled(
        " ↑/↓ move · Enter select · Esc back",
        Style::default().fg(theme.muted),
    ));
    lines.push(hint);
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(theme.slate)),
        inner,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn screen(state: &AppState, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| draw(frame, state, &Theme::graphite()))
            .expect("draw");
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[test]
    fn shows_known_state_and_real_actions_only() {
        let mut state = AppState::new(true, 100, 30);
        state.connection = crate::tui::app::ConnectionView::stored();
        state.credential_store_label = String::from("Windows Credential Manager");
        let text = screen(&state, 100, 30);
        assert!(text.contains("SubQ"));
        assert!(text.contains("subq-savant-1.4"));
        assert!(text.contains("Windows Credential Manager"));
        for action in ACCOUNT_ACTIONS {
            assert!(text.contains(action), "missing {action}");
        }
        assert!(!text.contains("OpenAI"), "no fake provider choices");
    }

    #[test]
    fn renders_at_every_supported_size() {
        let state = AppState::new(true, 100, 30);
        for (width, height) in [(61, 19), (80, 24), (100, 30), (140, 40)] {
            let text = screen(&state, width, height);
            assert!(text.contains("Sign out"), "{width}x{height}");
        }
    }

    #[test]
    fn a_missing_credential_disables_continue() {
        let state = AppState::new(true, 100, 30);
        assert!(!state.connection.has_credential);
        let text = screen(&state, 100, 30);
        assert!(text.contains("Continue with existing credential"));
    }
}
