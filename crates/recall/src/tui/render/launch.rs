//! Launch screen: the rope mark reveals in ~600 ms and is skippable.

use crate::tui::app::AppState;
use crate::tui::logo;
use crate::tui::theme::Theme;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

/// Fraction of the rope visible at each reveal stage.
pub fn reveal_fraction(stage: usize) -> f32 {
    match stage {
        0 => 0.3,
        1 => 0.6,
        _ => 1.0,
    }
}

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
    let stage = state.reveal_stage();
    let art = revealed(logo::rope_lines(theme), reveal_fraction(stage));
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

    if stage >= 3 {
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
            "coding agents with project memory",
            Style::default().fg(theme.slate),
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
        assert!(reveal_fraction(0) < reveal_fraction(1));
        assert!(reveal_fraction(1) < reveal_fraction(2));
        assert_eq!(reveal_fraction(2), reveal_fraction(3));
        let lines = rope_lines_for_test();
        let early = revealed(lines.clone(), reveal_fraction(0));
        let full = revealed(lines, reveal_fraction(3));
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
        state.elapsed_ms = 600;
        let late = render(&state);
        assert!(late.contains("Recall"));
    }

    #[test]
    fn caption_is_always_visible() {
        let state = AppState::new(false, 100, 30);
        assert!(render(&state).contains("coding agents with project memory"));
    }
}
