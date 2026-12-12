//! Launch screen: the rope mark reveals smoothly and is skippable.

use crate::tui::app::AppState;
use crate::tui::logo;
use crate::tui::theme::Theme;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

/// Truncate each art line to its first `fraction` of columns.
fn revealed(lines: Vec<Line<'static>>, fraction: f32) -> Vec<Line<'static>> {
    lines
        .into_iter()
        .map(|line| {
            let keep = ((line.spans.len() as f32) * fraction).ceil() as usize;
            Line::from(line.spans.into_iter().take(keep).collect::<Vec<_>>())
        })
        .collect()
}

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme) {
    let area = frame.area();
    let art = revealed(logo::rope_lines(theme), state.reveal_fraction());
    let art_height = art.len() as u16;
    let art_width = 22u16.min(area.width);
    let top = area.height.saturating_sub(art_height + 3) / 2;
    let art_area = Rect {
        x: area.width.saturating_sub(art_width) / 2,
        y: top,
        width: art_width,
        height: art_height,
    };
    frame.render_widget(Paragraph::new(art), art_area);

    if state.reveal_fraction() >= 1.0 {
        let word_area = Rect {
            x: area.x,
            y: top + art_height,
            width: area.width,
            height: 2,
        };
        let word = vec![Line::from(""), Line::from(vec![logo::wordmark(theme)])];
        frame.render_widget(Paragraph::new(word).alignment(Alignment::Center), word_area);
    }

    let caption_area = Rect {
        x: area.x,
        y: area.y + area.height.saturating_sub(2),
        width: area.width,
        height: 1,
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "a coding agent with project memory",
            Style::default().fg(theme.muted),
        )))
        .alignment(Alignment::Center),
        caption_area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::theme::Theme;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn render(state: &AppState) -> String {
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("test terminal");
        terminal
            .draw(|frame| draw(frame, state, &Theme::graphite()))
            .expect("draw");
        let buffer = terminal.backend().buffer();
        buffer
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>()
    }

    #[test]
    fn stages_reveal_more_of_the_mark() {
        let mut state = AppState::new(false, 100, 30);
        let early_fraction = state.reveal_fraction();
        let lines = rope_lines_for_test();
        let early = revealed(lines.clone(), early_fraction);
        state.elapsed_ms = crate::tui::app::REVEAL_TOTAL_MS;
        let full = revealed(lines, state.reveal_fraction());
        assert!(early[1].spans.len() < full[1].spans.len());
    }

    fn rope_lines_for_test() -> Vec<Line<'static>> {
        crate::tui::logo::rope_lines(&Theme::graphite())
    }

    #[test]
    fn wordmark_appears_only_when_complete() {
        let mut state = AppState::new(false, 100, 30);
        let early = render(&state);
        assert!(
            !early.contains("Recall"),
            "no wordmark before the reveal completes"
        );
        state.elapsed_ms = crate::tui::app::REVEAL_TOTAL_MS;
        let late = render(&state);
        assert!(late.contains("Recall"));
    }

    #[test]
    fn caption_is_always_visible() {
        let state = AppState::new(false, 100, 30);
        assert!(render(&state).contains("a coding agent with project memory"));
    }
}
