//! Provider-consent approval prompt.
//!
//! Shown when a run wants to send selected project content to the configured
//! model. Local filesystem trust is not enough: this prompt names the
//! workspace, the provider and host, what may be sent and what never is.

use crate::tui::app::AppState;
use crate::tui::layout;
use crate::tui::theme::Theme;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme, area: Rect) {
    let Some(prompt) = &state.approval else {
        return;
    };
    let rect = layout::approval_rect(area, &prompt.request);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.peach))
        .style(Style::default().bg(theme.slate))
        .title(Span::styled(
            format!(" Send project content to {}? ", prompt.request.provider),
            Style::default()
                .fg(theme.peach)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let mut lines: Vec<Line> = Vec::new();
    let inner_width = inner.width.saturating_sub(1) as usize;
    let content = layout::approval_content_lines(&prompt.request, inner_width);
    let rows = inner.height.saturating_sub(layout::APPROVAL_OPTIONS + 1) as usize;
    let max_scroll = content.len().saturating_sub(rows);
    let scroll = prompt.scroll.min(max_scroll);
    for detail in content.iter().skip(scroll).take(rows) {
        let style = if detail.ends_with(':') {
            Style::default().fg(theme.iris)
        } else {
            Style::default().fg(theme.text)
        };
        lines.push(Line::from(Span::styled(detail.clone(), style)));
    }
    while lines.len() < rows {
        lines.push(Line::from(""));
    }
    // One hint row between the details and the fixed options.
    let hint = if max_scroll > 0 {
        format!("  ▲▼ PgUp/PgDn · {}/{}", scroll + 1, max_scroll + 1)
    } else {
        String::new()
    };
    lines.push(Line::from(Span::styled(
        hint,
        Style::default().fg(theme.muted),
    )));
    for (index, (label, _decision)) in prompt.options().iter().enumerate() {
        let selected = index == prompt.selected;
        let style = if selected {
            Style::default()
                .fg(theme.ink)
                .bg(theme.peach)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.text).bg(theme.slate)
        };
        let hint = match index {
            0 => " (y)",
            1 => " (Y)",
            _ => " (n/Esc)",
        };
        lines.push(Line::from(Span::styled(
            format!("  {label}{hint}  "),
            style,
        )));
    }
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(theme.slate)),
        inner,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::consent::ApprovalRequest;
    use crate::tui::app::{AppState, ApprovalPrompt};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn state() -> AppState {
        let mut state = AppState::new(true, 100, 30);
        state.approval = Some(ApprovalPrompt {
            request_id: 1,
            request: ApprovalRequest::new(
                "recall",
                "SubQ Savant 1.4",
                "api.subq.ai",
                "searching for \"SessionStore\"",
            ),
            selected: 0,
            scroll: 0,
            armed: false,
        });
        state
    }

    fn screen(state: &AppState, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| draw(frame, state, &Theme::graphite(), frame.area()))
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
    fn names_the_workspace_provider_and_options() {
        let text = screen(&state(), 100, 30);
        assert!(text.contains("SubQ Savant 1.4"));
        assert!(text.contains("api.subq.ai"));
        assert!(text.contains("recall"));
        assert!(text.contains("Allow once"));
        assert!(text.contains("Allow for session"));
        assert!(text.contains("Deny"));
        assert!(text.contains("never sent"));
    }

    #[test]
    fn renders_at_every_supported_size() {
        let state = state();
        for (width, height) in [(61, 19), (80, 24), (100, 30), (140, 40)] {
            let text = screen(&state, width, height);
            assert!(text.contains("Allow once"), "{width}x{height}");
            assert!(text.contains("Deny"), "{width}x{height}");
        }
    }
}
