//! Welcome screen: connect, explore offline, or quit.
//!
//! The rope mark stays visible above the heading, the connection status is
//! always shown, and the composition is centered as one block.

use crate::tui::app::{AppState, WELCOME_OPTIONS};
use crate::tui::layout;
use crate::tui::render::components;
use crate::tui::silk::{self, GraphicsLevel};
use crate::tui::theme::Theme;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use ratatui::Frame;

fn option_style(theme: &Theme, index: usize, selected: bool, hovered: bool) -> Style {
    if selected {
        Style::default()
            .fg(theme.ink)
            .bg(theme.peach)
            .add_modifier(Modifier::BOLD)
    } else if hovered {
        Style::default().fg(theme.ink).bg(theme.iris)
    } else if index == 1 {
        Style::default().fg(theme.text).bg(theme.slate)
    } else {
        Style::default().fg(theme.text)
    }
}

fn option_label(index: usize, connected: bool) -> &'static str {
    match index {
        0 if connected => "  Reconnect SubQ  →  ",
        0 => "  Connect SubQ  →  ",
        1 => "  Explore offline demo  ",
        _ => "  Quit  ",
    }
}

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme) {
    let area = frame.area();

    let level = GraphicsLevel::from_env(theme).unwrap_or(GraphicsLevel::Mono);
    let mark = silk::large(level, 32, None);
    let logo_area = Rect {
        x: area.width.saturating_sub(32) / 2,
        y: layout::welcome_logo_row(area.height),
        width: 32.min(area.width),
        height: mark.len() as u16,
    };
    frame.render_widget(Paragraph::new(mark), logo_area);

    let title_row = layout::welcome_title_row(area.height);
    let title_area = Rect {
        x: area.x,
        y: title_row,
        width: area.width,
        height: 2,
    };
    let title = vec![
        components::heading("Welcome to Recall", theme),
        components::subtitle("a coding agent with project memory", theme),
    ];
    frame.render_widget(
        Paragraph::new(title).alignment(Alignment::Center),
        title_area,
    );

    for (index, rect) in layout::welcome_option_rects(area.width, area.height)
        .into_iter()
        .enumerate()
    {
        let selected = index == state.selected;
        let hovered = state.hover == Some(index);
        let label = format!(
            "{:<width$}",
            option_label(index, state.connection.has_credential),
            width = rect.width as usize
        );
        frame.render_widget(
            Paragraph::new(Line::from(ratatui::text::Span::styled(
                label,
                option_style(theme, index, selected, hovered),
            ))),
            rect,
        );
    }

    let options_bottom = layout::welcome_option_rects(area.width, area.height)
        .last()
        .map(|rect| rect.y + rect.height)
        .unwrap_or(area.height);
    let panel = Rect {
        x: area.x + area.width / 6,
        y: options_bottom + 1,
        width: area.width.saturating_sub(area.width / 3),
        height: area.height.saturating_sub(options_bottom + 2),
    };
    let mut lines = vec![Line::from(vec![
        ratatui::text::Span::styled("connection: ", Style::default().fg(theme.muted)),
        ratatui::text::Span::styled(
            state.connection.label.clone(),
            Style::default().fg(if state.connection.has_credential {
                theme.mint
            } else {
                theme.muted
            }),
        ),
    ])];
    if let Some(notice) = &state.notice {
        lines.push(components::feedback(
            components::FeedbackKind::Info,
            notice,
            theme,
        ));
    }
    if let Some(notice) = &state.auth_notice {
        lines.push(components::feedback(
            components::FeedbackKind::Success,
            notice,
            theme,
        ));
    }
    frame.render_widget(Paragraph::new(lines).alignment(Alignment::Center), panel);

    let hint = Rect {
        x: area.x,
        y: area.y + area.height.saturating_sub(1),
        width: area.width,
        height: 1,
    };
    frame.render_widget(
        Paragraph::new(components::navigation_hint(
            &[
                ("↑/↓", "move"),
                ("Enter", "select"),
                ("click", "option"),
                ("q", "quit"),
            ],
            theme,
        ))
        .alignment(Alignment::Center),
        hint,
    );
    let _ = WELCOME_OPTIONS;
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn render(state: &AppState) -> String {
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("test terminal");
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
    fn options_hint_and_logo_are_visible() {
        let state = AppState::new(true, 100, 30);
        let screen = render(&state);
        assert!(screen.contains("Welcome to Recall"));
        assert!(screen.contains("Connect SubQ"));
        assert!(screen.contains("Explore offline demo"));
        assert!(screen.contains("Quit"));
        assert!(screen.contains("Enter select"));
        assert!(
            screen.contains('▀') || screen.contains('█') || screen.contains('▄'),
            "silk mark stays visible"
        );
        assert!(screen.contains("connection: offline"));
    }

    #[test]
    fn stored_credential_changes_the_label_and_status() {
        let mut state = AppState::new(true, 100, 30);
        state.connection = crate::tui::app::ConnectionView::stored();
        let screen = render(&state);
        assert!(screen.contains("Reconnect SubQ"));
        assert!(screen.contains("SubQ: stored"));
    }

    #[test]
    fn monochrome_theme_renders_the_same_text() {
        let state = AppState::new(true, 100, 30);
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("test terminal");
        terminal
            .draw(|frame| draw(frame, &state, &Theme::mono()))
            .expect("draw");
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains("Connect SubQ"));
    }

    #[test]
    fn notices_are_shown() {
        let mut state = AppState::new(true, 100, 30);
        state.auth_notice = Some(String::from("Credential saved."));
        let screen = render(&state);
        assert!(screen.contains("Credential saved."));
    }

    #[test]
    fn hovered_option_is_styled_differently_from_plain() {
        let theme = Theme::graphite();
        let plain = option_style(&theme, 0, false, false);
        let hovered = option_style(&theme, 0, false, true);
        let selected = option_style(&theme, 0, true, false);
        assert_ne!(plain, hovered);
        assert_ne!(hovered, selected);
    }

    #[test]
    fn body_text_is_readable_not_surface_colored() {
        let theme = Theme::graphite();
        for index in 0..3 {
            let style = option_style(&theme, index, false, false);
            assert_ne!(style.fg, Some(theme.slate), "slate is a surface, not text");
        }
    }
}
