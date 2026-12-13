//! Launch screen: the silk mark with a travelling highlight, skippable.

use crate::tui::app::AppState;
use crate::tui::silk::{self, GraphicsLevel};
use crate::tui::theme::Theme;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use ratatui::Frame;

/// Width of the large mark on the launch screen.
pub const MARK_WIDTH: usize = 46;

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme) {
    let area = frame.area();
    let level = GraphicsLevel::from_env(theme).unwrap_or(GraphicsLevel::Mono);
    // One slow pass along the ribbon every 2.4 seconds; reduced motion is
    // static and the screen is skipped entirely.
    let phase = Some((state.elapsed_ms as f32 / 2400.0) % 1.0);
    let art = silk::large(level, MARK_WIDTH, phase);
    let art_height = art.len() as u16;
    let top = area.height.saturating_sub(art_height + 3) / 2;
    let art_area = Rect {
        x: area.width.saturating_sub(MARK_WIDTH as u16) / 2,
        y: top,
        width: MARK_WIDTH as u16,
        height: art_height,
    };
    frame.render_widget(Paragraph::new(art), art_area);

    if state.reveal_stage() >= crate::tui::app::REVEAL_STAGES {
        let word_area = Rect {
            x: area.x,
            y: top + art_height,
            width: area.width,
            height: 2,
        };
        let word = vec![
            Line::from(""),
            Line::from(ratatui::text::Span::styled(
                "Recall",
                Style::default()
                    .fg(theme.peach)
                    .add_modifier(Modifier::BOLD),
            )),
        ];
        frame.render_widget(Paragraph::new(word).alignment(Alignment::Center), word_area);
    }

    let caption_area = Rect {
        x: area.x,
        y: area.y + area.height.saturating_sub(2),
        width: area.width,
        height: 1,
    };
    frame.render_widget(
        Paragraph::new(Line::from(ratatui::text::Span::styled(
            "a coding agent with project memory",
            Style::default().fg(theme.muted),
        )))
        .alignment(Alignment::Center),
        caption_area,
    );

    // The release is identifiable from the first screen.
    let version_area = Rect {
        x: area.x,
        y: area.y + area.height.saturating_sub(1),
        width: area.width,
        height: 1,
    };
    frame.render_widget(
        Paragraph::new(Line::from(ratatui::text::Span::styled(
            format!("v{}", env!("CARGO_PKG_VERSION")),
            Style::default().fg(theme.muted),
        )))
        .alignment(Alignment::Center),
        version_area,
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

    #[test]
    fn version_is_displayed() {
        let state = AppState::new(false, 100, 30);
        assert!(render(&state).contains(&format!("v{}", env!("CARGO_PKG_VERSION"))));
    }

    #[test]
    fn the_mark_is_drawn_with_silk_glyphs() {
        let state = AppState::new(false, 100, 30);
        let screen = render(&state);
        assert!(
            screen.contains('▀') || screen.contains('█') || screen.contains('▄'),
            "half-block silk artwork is present"
        );
    }
}
