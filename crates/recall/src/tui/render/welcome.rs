//! Welcome screen: connect, explore offline, or quit.

use crate::tui::app::AppState;
use crate::tui::layout;
use crate::tui::theme::{space, Theme};
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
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

fn option_label(index: usize) -> &'static str {
    match index {
        0 => "  Connect SubQ  →  ",
        1 => "  Explore offline demo  ",
        _ => "  Quit  ",
    }
}

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme) {
    let area = frame.area();

    let title_row = layout::welcome_title_row(area.height);
    let title_area = Rect {
        x: area.x,
        y: title_row,
        width: area.width,
        height: 3,
    };
    let title = vec![
        Line::from(Span::styled(
            "Welcome to Recall",
            Style::default()
                .fg(theme.peach)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            "a coding agent with project memory",
            Style::default().fg(theme.muted),
        )),
        Line::from(""),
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
            option_label(index),
            width = rect.width as usize
        );
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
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
        x: area.x + space::LG,
        y: options_bottom + space::SM,
        width: area.width.saturating_sub(2 * space::LG),
        height: area.height.saturating_sub(options_bottom + space::SM + 1),
    };
    let mut lines = Vec::new();
    if let Some(notice) = &state.notice {
        lines.push(Line::from(Span::styled(
            format!("· {notice}"),
            Style::default().fg(theme.iris),
        )));
    }
    if let Some(report) = &state.offline_report {
        lines.push(Line::from(Span::styled(
            "Offline fixture demo:",
            Style::default().fg(theme.mint).add_modifier(Modifier::BOLD),
        )));
        for row in report.lines() {
            lines.push(Line::from(Span::styled(
                row.to_string(),
                Style::default().fg(theme.text),
            )));
        }
    }
    if !lines.is_empty() {
        frame.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .style(Style::default()),
            panel,
        );
    }

    let hint = Rect {
        x: area.x,
        y: area.y + area.height.saturating_sub(1),
        width: area.width,
        height: 1,
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "↑/↓ move · Enter select · click an option · q quit",
            Style::default().fg(theme.muted),
        )))
        .alignment(Alignment::Center),
        hint,
    );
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
    fn options_and_hint_are_visible() {
        let state = AppState::new(true, 100, 30);
        let screen = render(&state);
        assert!(screen.contains("Welcome to Recall"));
        assert!(screen.contains("Connect SubQ"));
        assert!(screen.contains("Explore offline demo"));
        assert!(screen.contains("Quit"));
        assert!(screen.contains("Enter select"));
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
    fn notice_and_offline_report_are_shown() {
        let mut state = AppState::new(true, 100, 30);
        state.notice = Some(String::from("Sign-in arrives in PR B."));
        state.offline_report = Some(String::from("accepted 3/5"));
        let screen = render(&state);
        assert!(screen.contains("Sign-in arrives in PR B."));
        assert!(screen.contains("accepted 3/5"));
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
