//! Scrollable, opaque output panel for project tool results.
//!
//! Read-only presentation: it renders lines the engine already bounded. It
//! never reads the filesystem and never feeds anything back into the
//! conversation or model context.

use crate::tui::app::AppState;
use crate::tui::layout;
use crate::tui::theme::Theme;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme, area: Rect) {
    let Some(panel) = &state.tool_output else {
        return;
    };
    let rect = layout::output_rect(area);
    frame.render_widget(Clear, rect);
    let border = if panel.running {
        theme.peach
    } else {
        theme.iris
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border))
        .style(Style::default().bg(theme.slate))
        .title(Span::styled(
            format!(" {} · {} ", panel.title, panel.status_label()),
            Style::default()
                .fg(theme.peach)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if panel.lines.is_empty() {
        let hint = if panel.running {
            "working… Esc cancels"
        } else {
            "no output"
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                hint.to_string(),
                Style::default().fg(theme.muted),
            )))
            .alignment(Alignment::Center)
            .style(Style::default().bg(theme.slate)),
            inner,
        );
        return;
    }
    let lines: Vec<Line> = panel
        .lines
        .iter()
        .skip(panel.scroll)
        .map(|line| {
            let style = if line.starts_with('…') || line.starts_with("error:") {
                Style::default().fg(theme.peach)
            } else if line.starts_with('>') {
                Style::default().fg(theme.mint)
            } else {
                Style::default().fg(theme.text)
            };
            Line::from(Span::styled(line.clone(), style))
        })
        .collect();
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(theme.slate))
            .wrap(Wrap { trim: false }),
        inner,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ToolStatus;
    use crate::tui::app::{AppState, OutputPanel};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn screen(state: &AppState, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| {
                // Background conversation text that must not bleed through.
                let background: Vec<Line> = (0..height)
                    .map(|row| Line::from(format!("BACKGROUND{row}")))
                    .collect();
                frame.render_widget(Paragraph::new(background), frame.area());
                draw(frame, state, &Theme::graphite(), frame.area());
            })
            .expect("draw");
        let cells = &terminal.backend().buffer().content;
        cells
            .chunks(width as usize)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect())
            .collect()
    }

    fn state_with(lines: Vec<String>) -> AppState {
        let mut state = AppState::new(true, 100, 30);
        state.tool_output = Some(OutputPanel {
            title: String::from("files · ."),
            lines,
            scroll: 0,
            status: Some(ToolStatus::Succeeded),
            running: false,
        });
        state
    }

    #[test]
    fn panel_is_opaque_and_shows_status_and_content() {
        let state = state_with(vec![
            String::from("src/main.rs  120 B"),
            String::from("src/lib.rs  80 B"),
        ]);
        let rows = screen(&state, 100, 30);
        let text = rows.join("\n");
        assert!(text.contains("files · ."));
        assert!(text.contains("succeeded · local · read-only"));
        assert!(text.contains("src/main.rs"));
        let rect = layout::output_rect(state.workspace_rects().conversation);
        for row in rect.y..rect.y + rect.height {
            let inside: String = rows[row as usize]
                .chars()
                .skip(rect.x as usize)
                .take(rect.width as usize)
                .collect();
            assert!(
                !inside.contains("BACKGROUND"),
                "row {row} bleeds through: {inside:?}"
            );
        }
    }

    #[test]
    fn panel_fits_every_supported_size() {
        let state = state_with((0..50).map(|index| format!("line {index}")).collect());
        for (width, height) in [(61, 19), (80, 24), (100, 30), (140, 40)] {
            let rows = screen(&state, width, height);
            assert_eq!(rows.len(), height as usize);
            let text = rows.join("\n");
            assert!(text.contains("files · ."), "{width}x{height}");
            let rect = layout::output_rect(
                layout::workspace(width, height, false, width >= 100, 1).conversation,
            );
            assert!(rect.x + rect.width <= width, "{width}x{height} geometry");
            assert!(rect.y + rect.height <= height, "{width}x{height} geometry");
        }
    }

    #[test]
    fn running_panel_says_so_and_offers_cancel() {
        let mut state = state_with(Vec::new());
        if let Some(panel) = &mut state.tool_output {
            panel.running = true;
            panel.status = None;
        }
        let text = screen(&state, 80, 24).join("\n");
        assert!(text.contains("running"));
        assert!(text.contains("Esc cancels"));
    }

    #[test]
    fn scroll_skips_earlier_lines() {
        let mut state = state_with((0..100).map(|index| format!("line {index}")).collect());
        if let Some(panel) = &mut state.tool_output {
            panel.scroll = 90;
        }
        let text = screen(&state, 80, 24).join("\n");
        assert!(text.contains("line 90"));
        assert!(!text.contains("line 0 "));
    }
}
