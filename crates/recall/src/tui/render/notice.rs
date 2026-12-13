//! Shared notification line for the terminal interface.
//!
//! One row, colored by severity, used by the chat workspace (directly above
//! the composer) and by the welcome screen. Notifications are presentation
//! only: they never enter the transcript, the model context or storage.

use crate::tui::app::{Notice, NoticeKind};
use crate::tui::theme::Theme;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

pub fn color(kind: NoticeKind, theme: &Theme) -> ratatui::style::Color {
    match kind {
        NoticeKind::Success => theme.mint,
        NoticeKind::Info => theme.iris,
        NoticeKind::Warning => theme.peach,
        NoticeKind::Error => theme.rose,
    }
}

pub fn glyph(kind: NoticeKind) -> &'static str {
    match kind {
        NoticeKind::Success => "✓",
        NoticeKind::Info => "·",
        NoticeKind::Warning => "!",
        NoticeKind::Error => "✕",
    }
}

/// The notice as one styled line, truncated to `width` cells so it can never
/// spill outside its reserved row.
pub fn line(notice: &Notice, theme: &Theme, width: u16) -> Line<'static> {
    let color = color(notice.kind, theme);
    Line::from(vec![
        Span::styled(
            format!(" {} ", glyph(notice.kind)),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            fit(&notice.text, width.saturating_sub(3) as usize),
            Style::default().fg(color),
        ),
    ])
}

pub fn draw(frame: &mut Frame, notice: &Notice, rect: Rect, theme: &Theme) {
    frame.render_widget(Paragraph::new(line(notice, theme, rect.width)), rect);
}

fn fit(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    let mut fitted: String = text.chars().take(width.saturating_sub(1)).collect();
    fitted.push('…');
    fitted
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn render(notice: &Notice, width: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, 1)).expect("terminal");
        terminal
            .draw(|frame| draw(frame, notice, frame.area(), &Theme::graphite()))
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
    fn every_kind_renders_its_text() {
        for kind in [
            NoticeKind::Success,
            NoticeKind::Info,
            NoticeKind::Warning,
            NoticeKind::Error,
        ] {
            let notice = Notice::new(kind, "something happened", 0);
            let row = render(&notice, 60);
            assert!(row.contains("something happened"), "{kind:?}: {row:?}");
            assert!(row.contains(glyph(kind)));
        }
    }

    #[test]
    fn long_text_is_truncated_inside_the_row() {
        let notice = Notice::new(NoticeKind::Error, "x".repeat(200), 0);
        let row = render(&notice, 40);
        assert_eq!(row.chars().count(), 40);
        assert!(row.ends_with('…'));
    }

    #[test]
    fn colors_are_distinct_per_kind() {
        let theme = Theme::graphite();
        let colors: Vec<_> = [
            NoticeKind::Success,
            NoticeKind::Info,
            NoticeKind::Warning,
            NoticeKind::Error,
        ]
        .into_iter()
        .map(|kind| color(kind, &theme))
        .collect();
        for (index, color) in colors.iter().enumerate() {
            assert!(
                !colors[..index].contains(color),
                "duplicate color {color:?}"
            );
        }
    }
}
